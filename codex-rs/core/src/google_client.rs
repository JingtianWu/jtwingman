//! The Gemini adapter in the client: a prompt goes to the model through the `codex-google`
//! crate, and its contract events come back as JT's stream events.

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_api::ApiError;
use codex_client::run_with_retry;
use codex_google::GOOGLE_GENERATIVE_AI_API;
use codex_google::GOOGLE_VERTEX_API;
use codex_google::model::GoogleModel;
use codex_google::model::normalize_model_id;
use codex_google::request::RequestOptions;
use codex_google::request::build_request;
use codex_google::transport::first_response_retry;
use codex_google::transport::first_response_retry_body;
use codex_google::transport::is_vertex_base_url;
use codex_google::transport::stream_generate_content_with_first_response_retry;
use codex_google::transport::stream_http_request;
use codex_http_client::HttpTransport;
use codex_login::CodexAuth;
use codex_model_provider::SharedModelProvider;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::InputModality;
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

/// Providers whose tool schemas go out in Gemini's subset.
const GEMINI_SCHEMA_PROVIDERS: [&str; 3] = ["google", "google-vertex", "google-gemini-cli"];

/// Streams one prompt through the Gemini API.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_google<T: HttpTransport>(
    provider: &SharedModelProvider,
    provider_id: &str,
    auth: Option<CodexAuth>,
    api_provider: codex_api::Provider,
    transport: T,
    prompt: &Prompt,
    model_info: &ModelInfo,
    effort: Option<&ReasoningEffort>,
) -> Result<ResponseStream> {
    // Gemini on Vertex, by model API, provider or a Vertex endpoint (`createStreamFn`).
    let vertex = model_info.wire_api.as_deref() == Some(GOOGLE_VERTEX_API)
        || provider_id == "google-vertex"
        || is_vertex_base_url(&api_provider.base_url);
    let api_key = auth
        .as_ref()
        .and_then(|auth| auth.api_key().map(str::to_string));
    // Vertex without a key signs with the machine's Google Cloud credentials.
    let mut headers = http::HeaderMap::new();
    if api_key.is_none() {
        if !vertex || !codex_google_auth::adc_available() {
            return Err(CodexErr::InvalidRequest(format!(
                "No credential for the `{provider_id}` provider: add one in Settings."
            )));
        }
        headers.extend(
            codex_google_auth::auth_headers()
                .await
                .map_err(CodexErr::InvalidRequest)?,
        );
    }
    headers.extend(api_provider.headers.clone());
    let google_provider = GEMINI_SCHEMA_PROVIDERS.contains(&provider_id);
    let model = GoogleModel {
        provider: provider_id.to_string(),
        // Google's providers send retired and shorthand ids as the ids Google serves.
        id: if google_provider {
            normalize_model_id(&model_info.slug)
        } else {
            model_info.slug.clone()
        },
        api: if vertex {
            GOOGLE_VERTEX_API.to_string()
        } else {
            GOOGLE_GENERATIVE_AI_API.to_string()
        },
        base_url: api_provider.base_url.clone(),
        reasoning: !model_info.supported_reasoning_levels.is_empty(),
        input: model_info
            .input_modalities
            .iter()
            .filter_map(|modality| match modality {
                InputModality::Text => Some("text".to_string()),
                InputModality::Image => Some("image".to_string()),
                _ => None,
            })
            .collect(),
    };
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: GOOGLE_GENERATIVE_AI_API,
        model_id: &model.id,
        reasoning: model.reasoning,
        disables_reasoning_effort: false,
        claude: ClaudeModelRef::new(&model.id),
    });
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: GOOGLE_GENERATIVE_AI_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    // The selected effort, else the model's default; Gemini holds it to the offered levels.
    let level = thinking_level(effort.or(model_info.default_reasoning_level.as_ref()));
    let body = build_request(
        &model,
        &context,
        &RequestOptions {
            max_tokens: prompt.max_output_tokens,
            thinking_level: level.map(str::to_string),
            clean_tool_schemas: google_provider,
            ..RequestOptions::default()
        },
    )
    .map_err(CodexErr::InvalidRequest)?;
    let http_request = stream_http_request(&model, api_key.as_deref(), &headers, &body)
        .map_err(CodexErr::InvalidRequest)?;
    // A Gemini 3 request that stalls before its first chunk is sent again with minimal thinking.
    let first_response = match first_response_retry(&model) {
        Some(wait) => first_response_retry_body(&model, &body)
            .map(|retry_body| {
                stream_http_request(&model, api_key.as_deref(), &headers, &retry_body)
                    .map(|retry_request| (wait, retry_request))
            })
            .transpose()
            .map_err(CodexErr::InvalidRequest)?,
        None => None,
    };
    let idle_timeout = api_provider.stream_idle_timeout;
    let rx_contract = run_with_retry(
        api_provider.retry.to_policy(),
        || http_request.clone(),
        |http_request, _attempt| {
            stream_generate_content_with_first_response_retry(
                &transport,
                &model,
                http_request,
                first_response.clone(),
                idle_timeout,
            )
        },
    )
    .await
    .map_err(|error| provider.map_api_error(ApiError::Transport(error)))?;
    Ok(response_stream(
        rx_contract,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}
