//! The Ollama adapter in the client: a prompt goes to the model through the `codex-ollama`
//! crate, and its contract events come back as JT's stream events.

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_api::ApiError;
use codex_chat_completions::thinking_profile::supported_profile_level;
use codex_chat_completions::thinking_profile::thinking_profile;
use codex_client::run_with_retry;
use codex_http_client::HttpTransport;
use codex_http_client::TransportError;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_model_provider::completions_model;
use codex_model_provider::ollama_server_auth;
use codex_ollama::model::OLLAMA_CLOUD_PROVIDER_ID;
use codex_ollama::model::OllamaModel;
use codex_ollama::model::is_hosted_cloud;
use codex_ollama::model::is_hosted_route;
use codex_ollama::request::RequestOptions;
use codex_ollama::request::build_request;
use codex_ollama::stream::is_context_overflow;
use codex_ollama::transport::chat_http_request;
use codex_ollama::transport::stream_chat;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;
use codex_transcript_policy::HistoryContext;
use codex_transcript_policy::PolicyModel;
use codex_transcript_policy::policy::OLLAMA_API;
use codex_transcript_policy::resolve_transcript_policy;
use codex_transcript_policy::sanitize_history;

use crate::chat_completions_client::thinking_level;
use crate::client_common::Prompt;
use crate::client_common::ResponseStream;
use crate::contract_bridge::contract_messages;
use crate::contract_bridge::contract_tools;
use crate::contract_stream::repair_plain_text_tool_calls;
use crate::contract_stream::response_stream;

fn transport_error(provider: &SharedModelProvider, error: TransportError) -> CodexErr {
    if let TransportError::Http {
        body: Some(body), ..
    } = &error
        && is_context_overflow(body)
    {
        return provider.map_api_error(ApiError::ContextWindowExceeded);
    }
    provider.map_api_error(ApiError::Transport(error))
}

/// Streams one prompt through Ollama's native chat.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_ollama<T: HttpTransport>(
    provider: &SharedModelProvider,
    provider_id: &str,
    auth: Option<CodexAuth>,
    api_provider: codex_api::Provider,
    transport: T,
    prompt: &Prompt,
    model_info: &ModelInfo,
    effort: Option<&ReasoningEffort>,
) -> Result<ResponseStream> {
    let completions = completions_model(provider_id, &api_provider.base_url, model_info);
    let mut model = OllamaModel {
        provider: provider_id.to_string(),
        id: model_info.slug.clone(),
        base_url: api_provider.base_url.clone(),
        reasoning: Some(completions.reasoning),
        input: model_info.input_modalities.clone(),
        context_tokens: None,
    };
    // A server the user runs is held to the served context; Ollama's service keeps its own.
    if !is_hosted_route(&model) {
        model.context_tokens = completions.context_window;
    }
    let api_key = ollama_server_auth(auth, &api_provider.base_url, provider.info())
        .and_then(|auth| auth.api_key().map(str::to_string));
    // A server the user runs signs in to Ollama's service itself; the service takes a key.
    if api_key.is_none()
        && (provider_id == OLLAMA_CLOUD_PROVIDER_ID || is_hosted_cloud(&api_provider.base_url))
    {
        return Err(CodexErr::InvalidRequest(format!(
            "No credential for the `{provider_id}` provider: add one in Settings."
        )));
    }
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: OLLAMA_API,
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
            api: OLLAMA_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    // The selected effort, else the model's default, held to the levels the model offers.
    let profile = thinking_profile(&completions);
    let level = supported_profile_level(
        &profile,
        thinking_level(effort.or(model_info.default_reasoning_level.as_ref()))
            .unwrap_or(profile.default_level),
    );
    let request = build_request(
        &model,
        &context,
        &RequestOptions {
            thinking_level: Some(level.to_string()),
            max_tokens: prompt.max_output_tokens,
        },
    );
    let mut http_request =
        chat_http_request(&model, api_key.as_deref(), &api_provider.headers, &request)
            .map_err(CodexErr::InvalidRequest)?;
    http_request.url = codex_ollama::transport::chat_url(&api_provider.base_url);
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |http_request, _attempt| {
            stream_chat(&transport, &model, &request, http_request, idle_timeout)
        },
    )
    .await
    .map_err(|error| transport_error(provider, error))?;
    let rx_contract = repair_plain_text_tool_calls(rx_contract, &tool_names);
    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}
