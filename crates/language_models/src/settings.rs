use std::sync::Arc;

use collections::HashMap;
use settings::RegisterSetting;

use crate::provider::{
    anthropic, anthropic::AnthropicSettings, anthropic_compatible::AnthropicCompatibleSettings,
    cloud::ZedDotDevSettings, open_ai::OpenAiSettings,
    open_ai_compatible::OpenAiCompatibleSettings, resolve_custom_headers,
};

#[derive(Debug, RegisterSetting)]
pub struct AllLanguageModelSettings {
    pub anthropic: AnthropicSettings,
    pub anthropic_compatible: HashMap<Arc<str>, AnthropicCompatibleSettings>,
    pub openai: OpenAiSettings,
    pub openai_compatible: HashMap<Arc<str>, OpenAiCompatibleSettings>,
    pub zed_dot_dev: ZedDotDevSettings,
}

fn custom_headers_from(
    provider_name: &str,
    raw: Option<HashMap<String, String>>,
    reserved: &[&str],
) -> http_client::CustomHeaders {
    raw.as_ref()
        .filter(|map| !map.is_empty())
        .map(|map| resolve_custom_headers(provider_name, map, reserved))
        .unwrap_or_default()
}

impl settings::Settings for AllLanguageModelSettings {
    const PRESERVED_KEYS: Option<&'static [&'static str]> = Some(&["version"]);

    fn from_settings(content: &settings::SettingsContent) -> Self {
        let language_models = content.language_models.clone().unwrap_or_default();
        let anthropic_compatible = language_models.anthropic_compatible.unwrap_or_default();
        let openai_compatible = language_models.openai_compatible.unwrap_or_default();
        Self {
            anthropic: language_models
                .anthropic
                .map(|anthropic| AnthropicSettings {
                    api_url: anthropic.api_url.unwrap_or_default(),
                    available_models: anthropic.available_models.unwrap_or_default(),
                    custom_headers: custom_headers_from(
                        "Anthropic",
                        anthropic.custom_headers,
                        anthropic::RESERVED_HEADER_NAMES,
                    ),
                })
                .unwrap_or_default(),
            anthropic_compatible: anthropic_compatible
                .into_iter()
                .map(|(key, value)| {
                    let provider_label = format!("Anthropic Compatible ({key})");
                    (
                        key,
                        AnthropicCompatibleSettings {
                            api_url: value.api_url,
                            available_models: value.available_models,
                            custom_headers: custom_headers_from(
                                &provider_label,
                                value.custom_headers,
                                anthropic::RESERVED_HEADER_NAMES,
                            ),
                        },
                    )
                })
                .collect(),
            openai: language_models
                .openai
                .map(|openai| OpenAiSettings {
                    api_url: openai.api_url.unwrap_or_default(),
                    available_models: openai.available_models.unwrap_or_default(),
                    custom_headers: custom_headers_from("OpenAI", openai.custom_headers, &[]),
                })
                .unwrap_or_default(),
            openai_compatible: openai_compatible
                .into_iter()
                .map(|(key, value)| {
                    let provider_label = format!("OpenAI Compatible ({key})");
                    (
                        key,
                        OpenAiCompatibleSettings {
                            api_url: value.api_url,
                            available_models: value.available_models,
                            custom_headers: custom_headers_from(
                                &provider_label,
                                value.custom_headers,
                                &[],
                            ),
                        },
                    )
                })
                .collect(),
            zed_dot_dev: language_models
                .zed_dot_dev
                .map(|zed_dot_dev| ZedDotDevSettings {
                    available_models: zed_dot_dev.available_models.unwrap_or_default(),
                })
                .unwrap_or_default(),
        }
    }
}
