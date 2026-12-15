//! The Chat Completions adapter in the client: a prompt goes to the model through the
//! `codex-chat-completions` crate, and its contract events come back as JT's stream events.

use codex_api::ApiError;
use codex_chat_completions::providers::lmstudio::LMSTUDIO_PROVIDER_ID;
use codex_chat_completions::providers::lmstudio::prepare_for_inference;
use codex_chat_completions::request::BuildError;
use codex_chat_completions::request::RequestOptions;
use codex_chat_completions::request::build_request;
use codex_chat_completions::thinking_profile::supported_profile_level;
use codex_chat_completions::thinking_profile::thinking_profile;
use codex_chat_completions::thinking_profile::transport_reasoning;
use codex_chat_completions::transport::completions_http_request;
use codex_chat_completions::transport::stream_completions;
use codex_client::run_with_retry;
use codex_http_client::HttpTransport;
use codex_http_client::TransportError;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_model_provider::completions_model;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;

use crate::client_common::Prompt;
use crate::client_common::ResponseStream;
use crate::contract_bridge::contract_messages;
use crate::contract_bridge::contract_tools;
use crate::contract_stream::repair_plain_text_tool_calls;
use crate::contract_stream::response_stream;
use codex_anthropic::model_contract::ClaudeModelRef;
use codex_transcript_policy::HistoryContext;
use codex_transcript_policy::PolicyModel;
use codex_transcript_policy::policy::OPENAI_COMPLETIONS_API;
use codex_transcript_policy::resolve_transcript_policy;
use codex_transcript_policy::sanitize_history;

/// OpenAI's error code when the prompt does not fit the model's context window.
const CONTEXT_LENGTH_EXCEEDED: &str = "context_length_exceeded";

/// JT's reasoning effort as the contract's thinking level.
pub(crate) fn thinking_level(effort: Option<&ReasoningEffort>) -> Option<&'static str> {
    Some(match effort? {
        ReasoningEffort::None => "off",
        ReasoningEffort::Minimal => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max | ReasoningEffort::Ultra | ReasoningEffort::Persistent => "max",
        ReasoningEffort::Custom(effort) if effort == "adaptive" => "adaptive",
        ReasoningEffort::Custom(_) => return None,
    })
}

fn transport_error(provider: &SharedModelProvider, error: TransportError) -> CodexErr {
    if let TransportError::Http {
        status,
        body: Some(body),
        ..
    } = &error
        && status.as_u16() == 400
        && body.contains(CONTEXT_LENGTH_EXCEEDED)
    {
        return provider.map_api_error(ApiError::ContextWindowExceeded);
    }
    provider.map_api_error(ApiError::Transport(error))
}

/// Streams one prompt through a Chat Completions endpoint. `session_id` keys the provider's
/// prompt cache and session affinity.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_chat_completions<T: HttpTransport + Clone + 'static>(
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
    let mut model = completions_model(provider_id, &api_provider.base_url, model_info);
    let api_key = auth
        .as_ref()
        .and_then(|auth| auth.api_key().map(str::to_string));
    // A server the user runs on this machine may take no key. Mantle takes this machine's AWS
    // credentials without a stored one.
    let mantle =
        provider_id == codex_model_provider::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID;
    if api_key.is_none() && model.endpoint.class != "local" && !mantle {
        return Err(CodexErr::InvalidRequest(format!(
            "No credential for the `{provider_id}` provider: add one in Settings."
        )));
    }
    // LM Studio loads the model at the context the conversation needs; the request names the
    // loaded instance.
    let mut instance_id = None;
    if model.provider == LMSTUDIO_PROVIDER_ID
        && let Some(prepared) = prepare_for_inference(
            &transport,
            &model,
            api_key.as_deref(),
            &api_provider.headers,
        )
        .await
    {
        model.id = prepared.model_key;
        instance_id = prepared.instance_id;
    }
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: OPENAI_COMPLETIONS_API,
        model_id: &model.id,
        reasoning: model.reasoning,
        disables_reasoning_effort: model.compat.get("supportsReasoningEffort")
            == Some(&serde_json::Value::Bool(false)),
        claude: ClaudeModelRef::new(&model.id),
    });
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: OPENAI_COMPLETIONS_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    // The selected effort, else the model's default, held to the levels the model offers.
    let profile = thinking_profile(&model);
    let level = supported_profile_level(
        &profile,
        thinking_level(effort.or(model_info.default_reasoning_level.as_ref()))
            .unwrap_or(profile.default_level),
    );
    let mut request = build_request(
        &model,
        &context,
        &RequestOptions {
            max_tokens: prompt.max_output_tokens,
            reasoning: transport_reasoning(&model, level).map(str::to_string),
            thinking_level: Some(level.to_string()),
            session_id: Some(session_id.to_string()),
            request_timeout: provider
                .info()
                .stream_idle_timeout_ms
                .map(std::time::Duration::from_millis),
            tool_choice: (prompt.tool_choice == crate::client_common::PromptToolChoice::None)
                .then(|| "none".to_string()),
            ..RequestOptions::default()
        },
    )
    .map_err(|error| match error {
        BuildError::ContextWindowExceeded(_) => {
            provider.map_api_error(ApiError::ContextWindowExceeded)
        }
        BuildError::NoConversationTurn(message) | BuildError::RequestTooLarge(message) => {
            CodexErr::InvalidRequest(message)
        }
    })?;
    if let Some(instance_id) = instance_id {
        request
            .payload
            .insert("model".to_string(), serde_json::Value::String(instance_id));
    }
    let mut http_request =
        completions_http_request(&model, api_key.as_deref(), &request, Some(session_id))
            .map_err(CodexErr::InvalidRequest)?;
    http_request.url = api_provider.url_for_path("chat/completions");
    http_request.headers.extend(api_provider.headers.clone());
    if mantle {
        codex_model_provider::amazon_bedrock::authorize(&mut http_request, auth.as_ref())
            .await
            .map_err(|error| CodexErr::InvalidRequest(error.to_string()))?;
    }
    // Foundry takes its key in Azure's header, or a token from the Azure CLI.
    if provider_id == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID {
        codex_model_provider::foundry_auth_header(auth.as_ref(), /*anthropic*/ false)
            .await
            .map_err(CodexErr::InvalidRequest)?
            .apply(&mut http_request.headers);
    }
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |http_request, _attempt| {
            stream_completions(&transport, &model, &request, http_request, idle_timeout)
        },
    )
    .await
    .map_err(|error| transport_error(provider, error))?;
    let rx_contract = if model.provider == LMSTUDIO_PROVIDER_ID {
        repair_plain_text_tool_calls(rx_contract, &tool_names)
    } else {
        rx_contract
    };
    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}

#[cfg(test)]
#[path = "chat_completions_client_tests.rs"]
mod tests;
