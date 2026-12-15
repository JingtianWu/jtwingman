//! The Radius adapter in the client: a prompt goes to the model through the `codex-radius`
//! crate, and its contract events come back as JT's stream events.

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_api::ApiError;
use codex_chat_completions::thinking_profile::ThinkingLevelOption;
use codex_chat_completions::thinking_profile::ThinkingProfile;
use codex_chat_completions::thinking_profile::supported_profile_level;
use codex_client::run_with_retry;
use codex_http_client::HttpTransport;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_model_provider::completions_model;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;
use codex_radius::RADIUS_API;
use codex_radius::RadiusModel;
use codex_radius::request::RequestOptions;
use codex_radius::request::build_request;
use codex_radius::transport::messages_http_request;
use codex_radius::transport::stream_messages;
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

/// Streams one prompt through Radius's messages endpoint. `session_id` is Pi's session option.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_radius<T: HttpTransport>(
    provider: &SharedModelProvider,
    provider_id: &str,
    auth: Option<CodexAuth>,
    api_provider: codex_api::Provider,
    transport: T,
    prompt: &Prompt,
    model_info: &ModelInfo,
    effort: Option<&ReasoningEffort>,
    session_id: &str,
) -> Result<ResponseStream> {
    let api_key = auth
        .as_ref()
        .and_then(|auth| auth.api_key().map(str::to_string))
        .ok_or_else(|| {
            CodexErr::InvalidRequest(format!(
                "No credential for the `{provider_id}` provider: add one in Settings."
            ))
        })?;
    let completions = completions_model(provider_id, &api_provider.base_url, model_info);
    let model = RadiusModel {
        provider: provider_id.to_string(),
        id: model_info.slug.clone(),
        base_url: api_provider.base_url.clone(),
    };
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: RADIUS_API,
        model_id: &model.id,
        reasoning: completions.reasoning,
        disables_reasoning_effort: false,
        claude: ClaudeModelRef::new(&model.id),
    });
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: RADIUS_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    // The selected effort, else the model's default, held to the levels the model offers.
    let profile = ThinkingProfile {
        levels: model_info
            .supported_reasoning_levels
            .iter()
            .filter_map(|preset| thinking_level(Some(&preset.effort)))
            .map(|id| ThinkingLevelOption { id, label: id })
            .collect(),
        default_level: thinking_level(model_info.default_reasoning_level.as_ref()).unwrap_or("off"),
    };
    let level = supported_profile_level(
        &profile,
        thinking_level(effort.or(model_info.default_reasoning_level.as_ref()))
            .unwrap_or(profile.default_level),
    );
    let body = build_request(
        &model,
        &context,
        &RequestOptions {
            reasoning: Some(level.to_string()),
            max_tokens: prompt.max_output_tokens,
            session_id: Some(session_id.to_string()),
        },
    )
    .map_err(CodexErr::InvalidRequest)?;
    let http_request = messages_http_request(&model, &api_key, &api_provider.headers, &body)
        .map_err(CodexErr::InvalidRequest)?;
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |http_request, _attempt| stream_messages(&transport, &model, http_request, idle_timeout),
    )
    .await
    .map_err(|error| provider.map_api_error(ApiError::Transport(error)))?;
    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}
