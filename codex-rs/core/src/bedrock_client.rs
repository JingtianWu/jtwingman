//! A turn through Amazon Bedrock's Converse API: the request in the credential's region, or the
//! model ARN's, signed for the `bedrock` service or sent with a Bedrock API key.

use codex_api::ApiError;
use codex_bedrock::BEDROCK_CONVERSE_API;
use codex_bedrock::model::BedrockModel;
use codex_bedrock::model::arn_region;
use codex_bedrock::request::build_request;
use codex_bedrock::request::cache_retention;
use codex_bedrock::stream::is_context_overflow;
use codex_bedrock::thinking::native_thinking_level_map;
use codex_bedrock::thinking::resolve_options;
use codex_bedrock::transport::converse_stream;
use codex_bedrock::transport::converse_stream_request;
use codex_bedrock::transport::endpoint_region;
use codex_bedrock::transport::runtime_endpoint;
use codex_client::run_with_retry;
use codex_http_client::HttpTransport;
use codex_http_client::TransportError;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_model_provider::amazon_bedrock::BEDROCK_SERVICE_NAME;
use codex_model_provider::amazon_bedrock::authorize_for;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;
use codex_transcript_policy::HistoryContext;
use codex_transcript_policy::PolicyModel;
use codex_transcript_policy::resolve_transcript_policy;
use codex_transcript_policy::sanitize_history;

use crate::chat_completions_client::thinking_level;
use crate::client_common::Prompt;
use crate::client_common::ResponseStream;
use crate::contract_bridge::contract_messages;
use crate::contract_bridge::contract_tools;
use crate::contract_stream::response_stream;

fn transport_error(provider: &SharedModelProvider, error: TransportError) -> CodexErr {
    if let TransportError::Http {
        status,
        body: Some(body),
        headers,
        ..
    } = &error
        && matches!(status.as_u16(), 400 | 424)
    {
        let error_type = headers
            .as_ref()
            .and_then(|headers| headers.get("x-amzn-errortype"))
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if is_context_overflow(&format!("{error_type} {body}")) {
            return provider.map_api_error(ApiError::ContextWindowExceeded);
        }
    }
    provider.map_api_error(ApiError::Transport(error))
}

/// Streams one prompt through Converse.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_bedrock<T: HttpTransport>(
    provider: &SharedModelProvider,
    provider_id: &str,
    auth: Option<CodexAuth>,
    api_provider: codex_api::Provider,
    transport: T,
    prompt: &Prompt,
    model_info: &ModelInfo,
    effort: Option<&ReasoningEffort>,
) -> Result<ResponseStream> {
    // The region a model ARN names, else the credential's; a standard runtime endpoint follows
    // it, a configured proxy is kept.
    let region = match arn_region(&model_info.slug) {
        Some(region) => region.to_string(),
        None => codex_model_provider::amazon_bedrock::region(auth.as_ref()).await,
    };
    let base_url = if endpoint_region(&api_provider.base_url).is_some() {
        runtime_endpoint(&region)
    } else {
        api_provider.base_url.clone()
    };
    let model = BedrockModel {
        provider: provider_id.to_string(),
        api: BEDROCK_CONVERSE_API.to_string(),
        id: model_info.slug.clone(),
        name: model_info.display_name.clone(),
        canonical_model_id: model_info.canonical_model_id.clone(),
        reasoning: !model_info.supported_reasoning_levels.is_empty(),
        input: model_info.input_modalities.clone(),
        max_tokens: model_info
            .max_output_tokens
            .and_then(|tokens| u64::try_from(tokens).ok())
            .unwrap_or(4096),
        thinking_level_map: native_thinking_level_map(
            &model_info.slug,
            model_info.canonical_model_id.as_deref(),
        )
        .unwrap_or_default(),
        region,
        base_url,
    };
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: BEDROCK_CONVERSE_API,
        model_id: &model.id,
        reasoning: model.reasoning,
        disables_reasoning_effort: false,
        claude: model.claude(),
    });
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: BEDROCK_CONVERSE_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    let level = thinking_level(effort.or(model_info.default_reasoning_level.as_ref()));
    let options = resolve_options(&model, level, prompt.max_output_tokens, Default::default());
    let body = build_request(&model, &context, &options, cache_retention(&model, None))
        .map_err(CodexErr::InvalidRequest)?;
    let mut http_request = converse_stream_request(&model, &body);
    http_request.headers.extend(api_provider.headers.clone());
    authorize_for(
        &mut http_request,
        auth.as_ref(),
        BEDROCK_SERVICE_NAME,
        Some(&model.region),
    )
    .await
    .map_err(|error| CodexErr::InvalidRequest(error.to_string()))?;
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |http_request, _attempt| converse_stream(&transport, &model, http_request, idle_timeout),
    )
    .await
    .map_err(|error| transport_error(provider, error))?;
    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}

#[cfg(test)]
#[path = "bedrock_client_tests.rs"]
mod tests;
