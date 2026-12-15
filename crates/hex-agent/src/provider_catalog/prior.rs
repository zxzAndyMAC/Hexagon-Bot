//! Documentation hints only. Never construct ConfirmedEffort or authorize media from this table.
use crate::{Api, EffortLevel};
use EffortLevel::*;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub enum EffortSpec {
    #[default]
    Unknown,
    Unsupported,
    Levels {
        values: Vec<EffortLevel>,
        default: Option<EffortLevel>,
    },
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct ModelPrior {
    pub context_window: Option<u32>,
    pub supports_vision: Option<bool>,
    pub effort_spec: EffortSpec,
}

/// Exact inference URL, protocol and API ID. No prefix, proxy, deployment or family inference.
pub fn model_prior(api: Api, endpoint: &str, model: &str) -> ModelPrior {
    use Api::*;
    use EffortSpec::*;
    let (context, vision, effort_spec) = match (api, endpoint) {
        // https://developers.openai.com/api/docs/models/{gpt-4o,gpt-4.1,gpt-5}
        (OpenAiChat, "https://api.openai.com/v1/chat/completions")
        | (OpenAiResponses, "https://api.openai.com/v1/responses") => match model {
            "gpt-4o" | "gpt-4o-2024-05-13" | "gpt-4o-2024-08-06" | "gpt-4o-2024-11-20" => {
                (128_000, true, Unsupported)
            }
            "gpt-4.1" | "gpt-4.1-2025-04-14" => (1_047_576, true, Unsupported),
            "gpt-5" | "gpt-5-2025-08-07" => (
                400_000,
                true,
                Levels {
                    values: vec![Minimal, Low, Medium, High],
                    default: None,
                },
            ),
            _ => return ModelPrior::default(),
        },
        // https://platform.claude.com/docs/en/models/overview and /models/{id}/overview
        // https://platform.claude.com/docs/en/build-with-claude/effort
        (AnthropicMessages, "https://api.anthropic.com/v1/messages") => match model {
            "claude-haiku-4-5-20251001" => (200_000, true, Unknown),
            "claude-opus-4-6" | "claude-sonnet-4-6" => (
                1_000_000,
                true,
                Levels {
                    values: vec![Low, Medium, High, Max],
                    default: Some(High),
                },
            ),
            "claude-opus-5-5" | "claude-sonnet-5-5" => (
                1_000_000,
                true,
                Levels {
                    values: vec![Low, Medium, High, XHigh, Max],
                    default: Some(if model == "claude-opus-5-5" {
                        Medium
                    } else {
                        High
                    }),
                },
            ),
            _ => return ModelPrior::default(),
        },
        // https://docs.modelstudio.console.alibabacloud.com/en/model-studio/qwen3-vl-plus
        (OpenAiChat, "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions")
            if model == "qwen3-vl-plus" =>
        {
            (262_144, true, Unknown)
        }
        // https://api-docs.deepseek.com/quick_start/pricing/ (Flash-1214, Pro-0813)
        (OpenAiChat, "https://api.deepseek.com/v1/chat/completions")
            if matches!(model, "deepseek-flash" | "deepseek-v4-pro") =>
        {
            (1_000_000, model == "deepseek-flash", Unknown)
        }
        _ => return ModelPrior::default(),
    };
    ModelPrior {
        context_window: Some(context),
        supports_vision: Some(vision),
        effort_spec,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Api::*;

    #[test]
    fn only_first_party_exact_routes_get_priors() {
        let url = "https://api.openai.com/v1/responses";
        for (model, n) in [
            ("gpt-4o", 128_000),
            ("gpt-4.1-2025-04-14", 1_047_576),
            ("gpt-5", 400_000),
        ] {
            let hint = model_prior(OpenAiResponses, url, model);
            assert_eq!(hint.context_window, Some(n));
            assert_eq!(hint.supports_vision, Some(true));
            assert_eq!(model_prior(OpenAiChat, url, model), ModelPrior::default());
            assert_eq!(
                model_prior(OpenAiResponses, "https://proxy.example/v1/responses", model),
                ModelPrior::default()
            );
        }
        assert_eq!(
            model_prior(OpenAiResponses, url, "gpt-5-test"),
            ModelPrior::default()
        );
        let claude = |id| {
            model_prior(
                AnthropicMessages,
                "https://api.anthropic.com/v1/messages",
                id,
            )
        };
        assert_eq!(
            claude("claude-haiku-4-5-20251001").context_window,
            Some(200_000)
        );
        assert!(matches!(
            claude("claude-sonnet-4-6").effort_spec,
            EffortSpec::Levels {
                default: Some(High),
                ..
            }
        ));
        assert_eq!(
            model_prior(
                OpenAiChat,
                "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
                "qwen3-vl-plus"
            )
            .context_window,
            Some(262_144)
        );
        assert_eq!(
            model_prior(
                OpenAiChat,
                "https://api.deepseek.com/v1/chat/completions",
                "deepseek-v4-pro"
            )
            .supports_vision,
            Some(false)
        );
    }
}
