//! OpenCode API types and streaming clients.
//!
//! This crate describes dynamically discovered OpenCode models and sends requests using
//! each model's advertised protocol and capabilities.

use language_model_core::ReasoningEffort;
use serde::{Deserialize, Serialize};

pub mod catalog;
pub mod completion;

pub const OPENCODE_API_URL: &str = "https://opencode.ai/zen";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ApiProtocol {
    OpenAiResponses,
    #[default]
    OpenAiChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OpenCodeSubscription {
    Zen,
    Go,
}

impl OpenCodeSubscription {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Zen => "Zen",
            Self::Go => "Go",
        }
    }

    pub fn id_prefix(&self) -> &'static str {
        match self {
            Self::Zen => "zen",
            Self::Go => "go",
        }
    }

    pub fn api_path_suffix(&self) -> &'static str {
        match self {
            Self::Zen => "",
            Self::Go => "/go",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Model {
    name: String,
    display_name: Option<String>,
    max_tokens: u64,
    max_output_tokens: Option<u64>,
    protocol: ApiProtocol,
    reasoning_effort_levels: Option<Vec<ReasoningEffort>>,
    custom_model_api_url: Option<String>,
    interleaved_reasoning: bool,
}

impl Model {
    pub fn new(
        name: String,
        display_name: Option<String>,
        max_tokens: u64,
        max_output_tokens: Option<u64>,
        protocol: ApiProtocol,
        reasoning_effort_levels: Option<Vec<ReasoningEffort>>,
        custom_model_api_url: Option<String>,
        interleaved_reasoning: bool,
    ) -> Self {
        Self {
            name,
            display_name,
            max_tokens,
            max_output_tokens,
            protocol,
            reasoning_effort_levels,
            custom_model_api_url,
            interleaved_reasoning,
        }
    }

    pub fn id(&self) -> &str {
        &self.name
    }

    pub fn display_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    pub fn protocol(&self) -> ApiProtocol {
        self.protocol
    }

    pub fn interleaved_reasoning(&self) -> bool {
        self.interleaved_reasoning
    }

    pub fn max_token_count(&self) -> u64 {
        self.max_tokens
    }

    pub fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
    }

    pub fn supports_tools(&self) -> bool {
        true
    }

    pub fn supported_reasoning_effort_levels(&self) -> Option<&[ReasoningEffort]> {
        self.reasoning_effort_levels.as_deref()
    }

    pub fn custom_model_api_url(&self) -> Option<&str> {
        self.custom_model_api_url.as_deref()
    }
}
