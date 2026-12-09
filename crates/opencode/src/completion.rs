//! Completion dispatch for OpenCode's advertised API protocols.
//!
//! Callers supply credentials, provider identity, and transport configuration,
//! keeping application settings and UI dependencies outside this crate.

use futures::StreamExt;
use http_client::{CustomHeaders, HttpClient};
use language_model_core::{
    LanguageModelCompletionError, LanguageModelCompletionStream, LanguageModelProviderId,
    LanguageModelProviderName, LanguageModelRequest, ReasoningEffort,
    chat_completion::ChatCompletionEventMapper,
};
use open_ai::completion::{
    ChatCompletionMaxTokensParameter, OpenAiResponseEventMapper, into_open_ai,
    into_open_ai_response,
};

use crate::{
    ApiProtocol,
    catalog::{DiscoveredModel, normalize_reasoning_effort},
};

/// Transport and identity for a completion, independent of application settings.
pub struct CompletionConfig<'a> {
    pub model: &'a DiscoveredModel,
    pub api_url: &'a str,
    pub api_key: &'a str,
    pub provider_id: LanguageModelProviderId,
    pub provider_name: LanguageModelProviderName,
    pub custom_headers: &'a CustomHeaders,
}

/// Converts a request and streams it using the model's advertised protocol.
///
/// Errors retain provider details for the caller's presentation and retry policy.
pub async fn stream_completion(
    client: &dyn HttpClient,
    config: CompletionConfig<'_>,
    mut request: LanguageModelRequest,
) -> Result<LanguageModelCompletionStream, LanguageModelCompletionError> {
    let model = &config.model.model;
    let api_url = config.api_url.trim_end_matches('/');
    match model.protocol() {
        ApiProtocol::OpenAiChat => {
            let effort = request
                .thinking_allowed
                .then(|| {
                    request
                        .thinking_effort
                        .as_deref()
                        .and_then(normalize_reasoning_effort)
                })
                .flatten();
            let mut request = into_open_ai(
                request,
                model.id(),
                true,
                false,
                model.max_output_tokens(),
                ChatCompletionMaxTokensParameter::MaxCompletionTokens,
                effort,
                model.interleaved_reasoning(),
            )?;
            prepare_deepseek_reasoning_content(&mut request, model.interleaved_reasoning());
            let stream = open_ai::stream_completion(
                client,
                config.provider_name.0.as_ref(),
                &format!("{api_url}/v1"),
                config.api_key,
                request,
                config.custom_headers,
            )
            .await?;
            Ok(ChatCompletionEventMapper::new()
                .map_stream(stream.boxed())
                .boxed())
        }
        ApiProtocol::OpenAiResponses => {
            let supports_none = model
                .supported_reasoning_effort_levels()
                .is_some_and(|levels| levels.contains(&ReasoningEffort::None));
            let request = into_open_ai_response(
                request,
                model.id(),
                true,
                false,
                model.max_output_tokens(),
                None,
                supports_none,
                &config.provider_id,
            )?;
            let stream = open_ai::responses::stream_response(
                client,
                config.provider_name.0.as_ref(),
                &format!("{api_url}/v1"),
                config.api_key,
                request,
                config.custom_headers,
            )
            .await?;
            Ok(OpenAiResponseEventMapper::new(config.provider_id)
                .map_stream(stream.boxed())
                .boxed())
        }
    }
}

/// Keeps DeepSeek's required reasoning field on every assistant message.
///
/// Empty reasoning is not retained in conversation history, but DeepSeek still
/// requires the field when replaying an assistant tool call.
pub fn prepare_deepseek_reasoning_content(
    request: &mut open_ai::Request,
    interleaved_reasoning: bool,
) {
    if !interleaved_reasoning || !request.model.starts_with("deepseek-") {
        return;
    }
    for message in &mut request.messages {
        if let open_ai::RequestMessage::Assistant {
            reasoning_content, ..
        } = message
        {
            reasoning_content.get_or_insert_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use futures::{AsyncReadExt, TryStreamExt};
    use http_client::{AsyncBody, FakeHttpClient, Response, http};
    use language_model_core::{
        LanguageModelCompletionEvent, LanguageModelRequestMessage, MessageContent, Role,
    };

    #[test]
    fn completion_dispatches_protocols_and_maps_streamed_text() -> Result<()> {
        for (protocol, model_id, path, response) in [
            (
                ApiProtocol::OpenAiChat,
                "model",
                "/zen/go/v1/chat/completions",
                "data: {\"id\":\"chat-1\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"},\"finish_reason\":null}]}\n\ndata: [DONE]\n\n",
            ),
            (
                ApiProtocol::OpenAiResponses,
                "model",
                "/zen/go/v1/responses",
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg-1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hello\"}\n\n",
            ),
        ] {
            futures::executor::block_on(async {
                let client = FakeHttpClient::create(move |mut request| async move {
                    assert_eq!(request.uri().path(), path);
                    assert_eq!(
                        request.headers().get("x-custom"),
                        Some(&http::HeaderValue::from_static("value"))
                    );
                    let mut body = String::new();
                    request.body_mut().read_to_string(&mut body).await?;
                    let body: serde_json::Value = serde_json::from_str(&body)?;
                    assert_eq!(body["model"], model_id);
                    Ok(Response::builder()
                        .status(200)
                        .body(AsyncBody::from(response))?)
                });
                let model = DiscoveredModel {
                    model: crate::Model::new(
                        model_id.into(),
                        None,
                        1000,
                        Some(100),
                        protocol,
                        None,
                        None,
                        false,
                    ),
                    supports_images: false,
                    supports_thinking: false,
                };
                let headers = CustomHeaders::new(vec![(
                    http::HeaderName::from_static("x-custom"),
                    http::HeaderValue::from_static("value"),
                )]);
                let request = LanguageModelRequest {
                    thinking_allowed: true,
                    messages: vec![LanguageModelRequestMessage {
                        role: Role::User,
                        content: vec![MessageContent::Text("Hi".into())],
                        cache: false,
                        reasoning_details: None,
                    }],
                    ..Default::default()
                };
                let events = stream_completion(
                    client.as_ref(),
                    CompletionConfig {
                        model: &model,
                        api_url: "https://opencode.ai/zen/go/",
                        api_key: "test-key",
                        provider_id: LanguageModelProviderId::new("opencode-go"),
                        provider_name: LanguageModelProviderName::new("OpenCode Go"),
                        custom_headers: &headers,
                    },
                    request,
                )
                .await?
                .try_collect::<Vec<_>>()
                .await?;
                let text = events
                    .into_iter()
                    .filter_map(|event| match event {
                        LanguageModelCompletionEvent::Text(text) => Some(text),
                        _ => None,
                    })
                    .collect::<String>();
                assert_eq!(text, "Hello", "{protocol:?}");
                anyhow::Ok(())
            })?;
        }
        Ok(())
    }
}
