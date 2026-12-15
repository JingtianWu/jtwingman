//! The Anthropic Messages adapter in the client: a prompt goes to Claude through the
//! `codex-anthropic` crate, and its contract events come back as JT's stream events.

use codex_anthropic::model_contract::ThinkingLevel;
use codex_anthropic::model_contract::resolve_claude_sonnet5_model_identity;
use codex_anthropic::request::AnthropicModel;
use codex_anthropic::request::SimpleOptions;
use codex_anthropic::request::build_request;
use codex_anthropic::request::resolve_simple_options;
use codex_anthropic::transport::messages_http_request;
use codex_anthropic::transport::stream_messages;
use codex_api::ApiError;
use codex_client::run_with_retry;
use codex_http_client::HttpTransport;
use codex_http_client::TransportError;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ReasoningEffort;

use crate::client_common::Prompt;
use crate::client_common::ResponseStream;
use crate::contract_bridge::contract_messages;
use crate::contract_bridge::contract_tools;
use crate::contract_stream::response_stream;
use codex_transcript_policy::HistoryContext;
use codex_transcript_policy::PolicyModel;
use codex_transcript_policy::policy::ANTHROPIC_MESSAGES_API;
use codex_transcript_policy::resolve_transcript_policy;
use codex_transcript_policy::sanitize_history;

/// Output limit for a model whose catalog entry names none.
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 32_000;
/// Anthropic's message when the prompt does not fit the model's context window.
const PROMPT_TOO_LONG: &str = "prompt is too long";

/// JT's reasoning effort as the contract's thinking level.
fn thinking_level(effort: Option<&ReasoningEffort>) -> Option<ThinkingLevel> {
    Some(match effort? {
        ReasoningEffort::None => ThinkingLevel::Off,
        ReasoningEffort::Minimal => ThinkingLevel::Minimal,
        ReasoningEffort::Low => ThinkingLevel::Low,
        ReasoningEffort::Medium => ThinkingLevel::Medium,
        ReasoningEffort::High => ThinkingLevel::High,
        ReasoningEffort::XHigh => ThinkingLevel::Xhigh,
        ReasoningEffort::Max | ReasoningEffort::Ultra | ReasoningEffort::Persistent => {
            ThinkingLevel::Max
        }
        ReasoningEffort::Custom(level) if level == "adaptive" => ThinkingLevel::High,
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
        && body.contains(PROMPT_TOO_LONG)
    {
        return provider.map_api_error(ApiError::ContextWindowExceeded);
    }
    provider.map_api_error(ApiError::Transport(error))
}

/// The model the request names.
fn anthropic_model(provider_id: &str, base_url: &str, model_info: &ModelInfo) -> AnthropicModel {
    AnthropicModel {
        provider: provider_id.to_string(),
        id: model_info.slug.clone(),
        // A Foundry deployment names its Claude model.
        canonical_model_id: if provider_id
            == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
        {
            Some(model_info.display_name.clone())
        } else if provider_id
            == codex_model_provider::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID
        {
            // Mantle names Claude `anthropic.<model>`.
            model_info
                .slug
                .strip_prefix("anthropic.")
                .map(str::to_string)
        } else {
            None
        },
        reasoning: !model_info.supported_reasoning_levels.is_empty(),
        input: model_info.input_modalities.clone(),
        max_tokens: model_info
            .max_output_tokens
            .and_then(|tokens| u64::try_from(tokens).ok())
            .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
        base_url: base_url.to_string(),
    }
}

/// Streams one prompt through Anthropic's Messages API.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_anthropic_messages<T: HttpTransport>(
    provider: &SharedModelProvider,
    provider_id: &str,
    auth: Option<CodexAuth>,
    api_provider: codex_api::Provider,
    transport: T,
    prompt: &Prompt,
    model_info: &ModelInfo,
    effort: Option<&ReasoningEffort>,
) -> Result<ResponseStream> {
    // Claude on Vertex signs its requests with the machine's Google Cloud credentials.
    let vertex = provider_id == codex_model_provider::ANTHROPIC_VERTEX_PROVIDER_ID;
    // Mantle takes this machine's AWS credentials without a stored one.
    let mantle =
        provider_id == codex_model_provider::amazon_bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID;
    let api_key = match auth
        .as_ref()
        .and_then(|auth| auth.api_key().map(str::to_string))
    {
        Some(api_key) => api_key,
        None if vertex || mantle => String::new(),
        None => {
            return Err(CodexErr::InvalidRequest(format!(
                "No credential for the `{provider_id}` provider: add one in Settings."
            )));
        }
    };
    let model = anthropic_model(provider_id, &api_provider.base_url, model_info);
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: ANTHROPIC_MESSAGES_API,
        model_id: &model.id,
        reasoning: model.reasoning,
        disables_reasoning_effort: false,
        claude: model.claude(),
    });
    let web_search = tools.web_search;
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: ANTHROPIC_MESSAGES_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    let mut reasoning = thinking_level(effort.or(model_info.default_reasoning_level.as_ref()));
    // Mantle disables Opus 4.7 thinking and maps Sonnet 5's off to low, including when
    // a configured effort bypasses the catalog's offered levels.
    if mantle {
        if model.id.contains("claude-opus-4-7") {
            reasoning = Some(ThinkingLevel::Off);
        } else if resolve_claude_sonnet5_model_identity(model.claude()).is_some()
            && reasoning == Some(ThinkingLevel::Off)
        {
            reasoning = Some(ThinkingLevel::Low);
        }
    }
    let options = resolve_simple_options(
        &model,
        SimpleOptions {
            max_tokens: prompt.max_output_tokens,
            reasoning,
            tool_choice: (prompt.tool_choice == crate::client_common::PromptToolChoice::None)
                .then_some(codex_anthropic::tool_projection::ToolChoice::None),
            disable_parallel_tool_use: !prompt.parallel_tool_calls,
            web_search,
            ..SimpleOptions::default()
        },
    );
    let request = build_request(&model, &context, options).map_err(CodexErr::InvalidRequest)?;
    let mut http_request =
        messages_http_request(&model, &api_key, &request).map_err(CodexErr::InvalidRequest)?;
    http_request.url = api_provider.url_for_path("v1/messages");
    http_request.headers.extend(api_provider.headers.clone());
    if vertex {
        vertex_request(&mut http_request, &api_provider.base_url, &model.id).await?;
    }
    // Mantle's Messages endpoint takes fine-grained tool streaming (`MANTLE_ANTHROPIC_BETA`),
    // and a Bedrock API key or a SigV4 signature.
    if mantle {
        const MANTLE_ANTHROPIC_BETA: &str = "fine-grained-tool-streaming-2025-05-14";
        let betas = match http_request
            .headers
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok())
        {
            Some(betas) => format!("{betas},{MANTLE_ANTHROPIC_BETA}"),
            None => MANTLE_ANTHROPIC_BETA.to_string(),
        };
        if let Ok(value) = http::HeaderValue::from_str(&betas) {
            http_request.headers.insert("anthropic-beta", value);
        }
        codex_model_provider::amazon_bedrock::authorize(&mut http_request, auth.as_ref())
            .await
            .map_err(|error| CodexErr::InvalidRequest(error.to_string()))?;
    }
    // Foundry takes its key as Anthropic's, or a token from the Azure CLI.
    if provider_id == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID {
        codex_model_provider::foundry_auth_header(auth.as_ref(), /*anthropic*/ true)
            .await
            .map_err(CodexErr::InvalidRequest)?
            .apply(&mut http_request.headers);
    }
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |request, _attempt| stream_messages(&transport, &model, request, idle_timeout),
    )
    .await
    .map_err(|error| transport_error(provider, error))?;

    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}

/// The Messages request as Vertex AI takes it (`@anthropic-ai/vertex-sdk`): the model in the
/// path rather than the body, the Vertex `anthropic_version` in the body, and the machine's
/// Google Cloud credentials in place of a key.
async fn vertex_request(
    http_request: &mut codex_http_client::Request,
    base_url: &str,
    model_id: &str,
) -> Result<()> {
    const VERTEX_ANTHROPIC_VERSION: &str = "vertex-2023-10-16";
    let project = codex_model_provider::anthropic_vertex_project_id().ok_or_else(|| {
        CodexErr::InvalidRequest(
            "No Google Cloud project for Claude on Vertex: set ANTHROPIC_VERTEX_PROJECT_ID or GOOGLE_CLOUD_PROJECT, or use credentials that name one.".to_string(),
        )
    })?;
    let region = codex_model_provider::anthropic_vertex_region_from_base_url(base_url)
        .unwrap_or_else(codex_model_provider::anthropic_vertex_region);
    let base = base_url.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    http_request.url = format!(
        "{base}/v1/projects/{project}/locations/{region}/publishers/anthropic/models/{model_id}:streamRawPredict"
    );
    if let Some(codex_http_client::RequestBody::Json(serde_json::Value::Object(body))) =
        http_request.body.as_mut()
    {
        body.remove("model");
        body.entry("anthropic_version")
            .or_insert_with(|| serde_json::Value::String(VERTEX_ANTHROPIC_VERSION.to_string()));
    }
    http_request.headers.remove("x-api-key");
    http_request.headers.remove("anthropic-version");
    let headers = codex_google_auth::auth_headers()
        .await
        .map_err(CodexErr::InvalidRequest)?;
    http_request.headers.extend(headers);
    Ok(())
}

#[cfg(test)]
#[path = "anthropic_client_tests.rs"]
mod tests;
