//! Cherry Studio provider-registry snapshot. Provenance and hashes in data/provider-catalog.
pub(crate) mod prior;
use crate::{
    AgentError::InvalidFrame,
    Api::{self, *},
    Result, provider_url,
};
use serde::Deserialize;
use std::collections::BTreeMap;
const SNAPSHOT: &str = include_str!("../data/provider-catalog/providers.json");
const EXTRAS: &str = include_str!("../data/provider-catalog/extras.json");

#[derive(Deserialize)]
struct Registry<T> {
    providers: T,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    endpoint_configs: BTreeMap<String, Endpoint>,
    auth_methods: Option<Vec<String>>,
    pub metadata: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct Endpoint {
    #[serde(rename = "baseUrl")]
    base: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Extra {
    pub icon_key: String,
    #[serde(default)]
    pub sample_models: Vec<String>,
}

pub(super) fn registry() -> Result<(Vec<Entry>, BTreeMap<String, Extra>)> {
    let entries: Registry<Vec<Entry>> = serde_json::from_str(SNAPSHOT).map_err(|_| InvalidFrame)?;
    let extras: Registry<BTreeMap<String, Extra>> =
        serde_json::from_str(EXTRAS).map_err(|_| InvalidFrame)?;
    Ok((entries.providers, extras.providers))
}

impl Entry {
    pub fn route(&self) -> Result<Option<(Api, String)>> {
        if matches!(
            self.id.as_str(),
            "aws-bedrock" | "vertexai" | "azure-openai" | "copilot"
        ) || self.auth_methods.iter().flatten().any(|m| m != "api-key")
        {
            return Ok(None);
        }
        let Some((api, endpoint)) = [
            ("openai-chat-completions", OpenAiChat),
            ("anthropic-messages", AnthropicMessages),
        ]
        .into_iter()
        .find_map(|(name, api)| self.endpoint_configs.get(name).map(|e| (api, e))) else {
            return Ok(None);
        };
        let base = endpoint.base.as_deref().unwrap_or("");
        let stored = if self.id == "gateway" {
            "https://ai-gateway.vercel.sh/v1".into()
        } else if base.is_empty() {
            String::new()
        } else {
            // A trailing slash in the upstream registry suppresses automatic /v1.
            let target = match api {
                AnthropicMessages => format!("{}/v1/messages", base.trim_end_matches('/')),
                _ if base.ends_with('/') => format!("{base}chat/completions"),
                _ => provider_url::preview(api, base)?.inference,
            };
            provider_url::fit_base(api, &target)?
        };
        Ok(Some((api, stored)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_integrity() -> Result<()> {
        assert_eq!(
            hex_core::sha256(SNAPSHOT.as_bytes()).to_hex(),
            "fb00fbd89fc661e05f6645d943c5c50dd9110ad2c6857343dd5324941d5a4e34"
        );
        assert_eq!(
            hex_core::sha256(EXTRAS.as_bytes()).to_hex(),
            "04becc586e6d0c63604ce49583ca6567e9396ea3354e05d60a7db32fc2325a9c"
        );
        let (entries, extras) = registry()?;
        assert_eq!((entries.len(), extras.len()), (66, 66));
        Ok(())
    }
    // Frozen expectations from Hexagon 00455b24, independent of conversion.
    #[test]
    fn final_request_urls_for_all_56() -> Result<()> {
        use Api::{AnthropicMessages as A, OpenAiChat as O};
        let expected: &[(&str, Api, &str)] = &[
            (
                "cherryin",
                O,
                "https://open.cherryin.net/v1/chat/completions",
            ),
            (
                "silicon",
                O,
                "https://api.siliconflow.cn/v1/chat/completions",
            ),
            ("aihubmix", O, "https://aihubmix.com/v1/chat/completions"),
            ("ovms", O, "http://localhost:8000/v3/chat/completions"),
            ("ocoolai", O, "https://api.ocoolai.com/v1/chat/completions"),
            (
                "zhipu",
                O,
                "https://open.bigmodel.cn/api/paas/v4/chat/completions",
            ),
            (
                "deepseek",
                O,
                "https://api.deepseek.com/v1/chat/completions",
            ),
            (
                "alayanew",
                O,
                "https://deepseek.alayanew.com/v1/chat/completions",
            ),
            ("dmxapi", O, "https://www.dmxapi.cn/v1/chat/completions"),
            ("aionly", O, "https://api.aiionly.com/v1/chat/completions"),
            (
                "burncloud",
                O,
                "https://ai.burncloud.com/v1/chat/completions",
            ),
            ("302ai", O, "https://api.302.ai/v1/chat/completions"),
            (
                "lanyun",
                O,
                "https://maas-api.lanyun.net/v1/chat/completions",
            ),
            ("ph8", O, "https://ph8.co/v1/chat/completions"),
            (
                "sophnet",
                O,
                "https://www.sophnet.com/api/open-apis/v1/chat/completions",
            ),
            (
                "ppio",
                O,
                "https://api.ppinfra.com/v3/openai/chat/completions",
            ),
            ("qiniu", O, "https://api.qnaigc.com/v1/chat/completions"),
            (
                "openrouter",
                O,
                "https://openrouter.ai/api/v1/chat/completions",
            ),
            ("ollama", A, "http://localhost:11434/v1/messages"),
            (
                "radeon-cloud",
                O,
                "https://developer.amd.com.cn/radeon/v1/chat/completions",
            ),
            (
                "tokendance",
                O,
                "https://tokendance.space/gateway/v1/chat/completions",
            ),
            ("new-api", O, "http://localhost:3000/v1/chat/completions"),
            ("lmstudio", O, "http://localhost:1234/v1/chat/completions"),
            ("litellm", O, "http://localhost:4000/v1/chat/completions"),
            ("anthropic", A, "https://api.anthropic.com/v1/messages"),
            ("omlx", O, "http://localhost:8000/v1/chat/completions"),
            (
                "opencode",
                O,
                "https://opencode.ai/zen/go/v1/chat/completions",
            ),
            ("moonshot", O, "https://api.moonshot.cn/v1/chat/completions"),
            (
                "moonshot-global",
                O,
                "https://api.moonshot.ai/v1/chat/completions",
            ),
            (
                "baichuan",
                O,
                "https://api.baichuan-ai.com/v1/chat/completions",
            ),
            (
                "dashscope",
                O,
                "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
            ),
            ("stepfun", O, "https://api.stepfun.com/v1/chat/completions"),
            (
                "doubao",
                O,
                "https://ark.cn-beijing.volces.com/api/v3/chat/completions",
            ),
            ("minimax", O, "https://api.minimaxi.com/v1/chat/completions"),
            ("groq", O, "https://api.groq.com/openai/v1/chat/completions"),
            ("together", O, "https://api.together.ai/v1/chat/completions"),
            (
                "fireworks",
                O,
                "https://api.fireworks.ai/inference/v1/chat/completions",
            ),
            (
                "nvidia",
                O,
                "https://integrate.api.nvidia.com/v1/chat/completions",
            ),
            ("grok", O, "https://api.x.ai/v1/chat/completions"),
            ("mistral", O, "https://api.mistral.ai/v1/chat/completions"),
            ("jina", O, "https://api.jina.ai/v1/chat/completions"),
            (
                "perplexity",
                O,
                "https://api.perplexity.ai/chat/completions",
            ),
            (
                "modelscope",
                O,
                "https://api-inference.modelscope.cn/v1/chat/completions",
            ),
            (
                "xirang",
                O,
                "https://wishub-x1.ctyun.cn/v1/chat/completions",
            ),
            (
                "tokenhub",
                O,
                "https://tokenhub.tencentmaas.com/v1/chat/completions",
            ),
            (
                "baidu-cloud",
                O,
                "https://qianfan.baidubce.com/v2/chat/completions",
            ),
            ("gpustack", O, ""),
            (
                "voyageai",
                O,
                "https://api.voyageai.com/v1/chat/completions",
            ),
            ("poe", O, "https://api.poe.com/v1/chat/completions"),
            (
                "longcat",
                O,
                "https://api.longcat.chat/openai/v1/chat/completions",
            ),
            (
                "huggingface",
                O,
                "https://router.huggingface.co/v1/chat/completions",
            ),
            (
                "gateway",
                O,
                "https://ai-gateway.vercel.sh/v1/chat/completions",
            ),
            ("cerebras", O, "https://api.cerebras.ai/v1/chat/completions"),
            ("mimo", O, "https://api.xiaomimimo.com/v1/chat/completions"),
            ("zai", O, "https://api.z.ai/api/paas/v4/chat/completions"),
            (
                "minimax-global",
                O,
                "https://api.minimax.io/v1/chat/completions",
            ),
        ];
        assert_eq!(expected.len(), 56);
        let mut rows = expected.iter();
        for entry in registry()?.0 {
            let Some((api, base)) = entry.route()? else {
                continue;
            };
            let &(id, kind, target) = rows.next().ok_or(InvalidFrame)?;
            assert_eq!((entry.id.as_str(), api), (id, kind));
            let expected_base = match id {
                "gpustack" => "",
                "perplexity" => "https://api.perplexity.ai/chat/completions",
                "anthropic" => "https://api.anthropic.com",
                "ollama" => "http://localhost:11434",
                _ => target
                    .strip_suffix("/chat/completions")
                    .ok_or(InvalidFrame)?,
            };
            assert_eq!(base, expected_base, "{id}");
            if !target.is_empty() {
                let urls = provider_url::preview(api, &base)?;
                assert_eq!(urls.base_url, base, "{id}");
                assert_eq!(urls.inference, target, "{id}");
            }
        }
        assert!(rows.next().is_none());
        Ok(())
    }
}
