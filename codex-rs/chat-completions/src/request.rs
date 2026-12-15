//! A Chat Completions request from the contract's context.

use std::sync::LazyLock;
use std::time::Duration;

use codex_protocol::conversation::Context;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use url::Url;

pub use crate::budget::BuildError;
use crate::budget::apply_max_tokens;
use crate::budget::has_conversation_turn;
pub use crate::cache::CacheRetention;
use crate::cache::apply_anthropic_cache_control;
use crate::cache::prompt_cache_key;
use crate::cache::prompt_cache_params;
use crate::cache::resolve_cache_control;
use crate::compat::Compat;
use crate::compat::is_native_openai_endpoint;
use crate::compat::resolve_compat;
use crate::messages::convert_messages;
use crate::messages::has_tool_call_history;
use crate::model::CompletionsModel;
use crate::providers;
use crate::reasoning::clamp_thinking_level;
use crate::reasoning::is_thinking_enabled;
use crate::reasoning::request_reasoning;
use crate::replay::apply_completions_replay;
use crate::replay::flatten_to_string_content;
use crate::replay::strip_to_role_content;
use crate::tools::convert_tools;

/// Request options every caller may set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestOptions {
    /// The thinking level the transport is asked for (`off` through `max`); it is clamped to the
    /// model's levels.
    pub reasoning: Option<String>,
    /// The conversation's thinking level, as the provider's wrappers read it (`adaptive` kept).
    pub thinking_level: Option<String>,
    pub max_tokens: Option<u64>,
    pub cache_retention: CacheRetention,
    /// The conversation's id, which keys the provider's prompt cache.
    pub session_id: Option<String>,
    /// Explicit provider timeout, when configured; overrides provider-owned stall windows.
    pub request_timeout: Option<Duration>,
    /// The tool choice to ask for (`none` for a reply that calls no tools), sent with tools.
    pub tool_choice: Option<String>,
}

/// A request ready to send, with how its stream is read.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionsRequest {
    pub payload: Map<String, Value>,
    pub compat: Compat,
    /// Whether streamed reasoning becomes thinking blocks.
    pub emit_reasoning: bool,
    /// A reply given only as reasoning becomes the answer.
    pub promote_thinking_only_answer: bool,
    /// Headers the provider adds.
    pub headers: Vec<(&'static str, String)>,
    pub(crate) stream_timeouts: Option<providers::StreamTimeouts>,
}

/// The endpoint classes of OpenAI's own endpoints.
fn is_native_openai_class(class: &str) -> bool {
    matches!(class, "openai-public" | "openai" | "azure-openai")
}

/// Binary thinking switches for formats that take no scalar effort. Returns whether the switch
/// replaces the effort field.
fn apply_binary_thinking(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    compat: &Compat,
    thinking_enabled: bool,
) -> bool {
    if !model.reasoning {
        return false;
    }
    match compat.thinking_format.as_str() {
        "qwen-chat-template" => {
            let mut kwargs = match params.remove("chat_template_kwargs") {
                Some(Value::Object(existing)) => existing,
                _ => Map::new(),
            };
            kwargs.insert("enable_thinking".to_string(), json!(thinking_enabled));
            params.insert("chat_template_kwargs".to_string(), Value::Object(kwargs));
            true
        }
        "qwen" => {
            params.insert("enable_thinking".to_string(), json!(thinking_enabled));
            true
        }
        "together" => {
            params.insert(
                "reasoning".to_string(),
                json!({ "enabled": thinking_enabled }),
            );
            !thinking_enabled
        }
        _ => false,
    }
}

/// Builds the request for `context`, inside the provider's stream wrappers.
pub fn build_request(
    model: &CompletionsModel,
    context: &Context,
    options: &RequestOptions,
) -> Result<CompletionsRequest, BuildError> {
    let mut model = model.clone();
    let mut options = options.clone();
    providers::prepare(&mut model, &mut options);
    let normalized;
    let context = match context
        .tools
        .as_deref()
        .and_then(|tools| providers::normalize_tool_schemas(&model, tools))
    {
        Some(tools) => {
            normalized = Context {
                tools: Some(tools),
                ..context.clone()
            };
            &normalized
        }
        None => context,
    };
    let mut request = build_managed_request(&model, context, &options)?;
    request.promote_thinking_only_answer =
        providers::patch(&mut request.payload, &model, context, &options);
    providers::finalize(&mut request.payload, &model, &options)?;
    request.headers = providers::headers(&model, options.session_id.as_deref());
    request.stream_timeouts = providers::stream_timeouts(&model, options.request_timeout);
    Ok(request)
}

/// The managed transport's request.
fn build_managed_request(
    model: &CompletionsModel,
    context: &Context,
    options: &RequestOptions,
) -> Result<CompletionsRequest, BuildError> {
    let compat = resolve_compat(model);
    let class = model.endpoint.class.as_str();
    let proxy_like = class != "default" && !is_native_openai_class(class);
    let retention = options.cache_retention;
    let open_router_route =
        class == "openrouter" || (class == "default" && model.provider == "openrouter");
    let cache_control = resolve_cache_control(&compat, retention, open_router_route);
    let mark_tools = class != "modelstudio-native"
        && !(class == "default"
            && matches!(
                model.provider.as_str(),
                "modelstudio" | "dashscope" | "qwen"
            ));
    let (mut messages, cache_opt_outs) = convert_messages(model, context, &compat);
    apply_completions_replay(&mut messages, context, model, &compat);
    if compat.strict_message_keys {
        messages = strip_to_role_content(messages);
    }
    if compat.requires_string_content {
        messages = flatten_to_string_content(messages);
    }
    if compat.requires_non_empty_user_or_assistant_message && !has_conversation_turn(&messages) {
        return Err(BuildError::NoConversationTurn(format!(
            "OpenAI-compatible chat payload for {}/{} contains no non-empty user or assistant messages; refusing to send a system/tool-only request.",
            model.provider, model.id
        )));
    }

    let mut params = Map::new();
    params.insert("model".to_string(), json!(model.id));
    params.insert("messages".to_string(), Value::Array(messages));
    params.insert("stream".to_string(), json!(true));
    params.extend(prompt_cache_params(model, retention, &compat));
    if compat.supports_usage_in_streaming {
        params.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }
    if compat.supports_store {
        params.insert("store".to_string(), json!(false));
    }
    if compat.supports_prompt_cache_key
        && let Some(key) = prompt_cache_key(options.session_id.as_deref(), retention)
    {
        params.insert("prompt_cache_key".to_string(), json!(key));
    }
    if compat.supports_tools {
        let has_history = has_tool_call_history(&context.messages);
        match &context.tools {
            Some(tools) => {
                let converted = convert_tools(tools, model, &compat);
                // An empty tool list is sent as given; one emptied by projection is not.
                if !converted.is_empty() || tools.is_empty() {
                    params.insert("tools".to_string(), Value::Array(converted));
                } else if has_history {
                    params.insert("tools".to_string(), json!([]));
                }
                if proxy_like
                    && params
                        .get("tools")
                        .and_then(Value::as_array)
                        .is_some_and(|tools| !tools.is_empty())
                {
                    params.insert("tool_choice".to_string(), json!("auto"));
                }
            }
            None if has_history => {
                params.insert("tools".to_string(), json!([]));
            }
            None => {}
        }
        if let Some(choice) = &options.tool_choice
            && params
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|tools| !tools.is_empty())
        {
            params.insert("tool_choice".to_string(), json!(choice));
        }
        if proxy_like
            && params
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
        {
            params.remove("tools");
            params.remove("tool_choice");
        }
    }

    let is_open_router = compat.thinking_format == "openrouter";
    // Only model metadata can declare a missing effort selector; endpoint defaults cannot.
    let uses_binary_open_router_thinking = is_open_router
        && (model.compat_bool("supportsReasoningEffort") == Some(false)
            || matches!(
                model.compat.get("supportedReasoningEfforts"),
                Some(Value::Array(efforts)) if efforts.is_empty()
            ));
    // Without a level asked for, the managed transport reasons at `high`.
    let requested = match options.reasoning.as_deref() {
        Some(level) => Some(clamp_thinking_level(model, level)),
        None if uses_binary_open_router_thinking => None,
        None => Some("high"),
    };
    let emit_reasoning =
        model.reasoning && is_thinking_enabled(options.reasoning.as_deref().unwrap_or("high"));
    let reasoning = request_reasoning(model, requested);
    apply_max_tokens(
        &mut params,
        model,
        options.max_tokens,
        &compat,
        proxy_like,
        reasoning.thinking_enabled,
    )?;
    if is_open_router && model.reasoning {
        if uses_binary_open_router_thinking && let Some(enabled) = reasoning.thinking_enabled {
            params.insert("reasoning".to_string(), json!({ "enabled": enabled }));
        } else if let Some(effort) = &reasoning.effort {
            params.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
    }
    let binary_replaces_effort = apply_binary_thinking(
        &mut params,
        model,
        &compat,
        reasoning.thinking_enabled.unwrap_or(false),
    );
    if !is_open_router
        && model.reasoning
        && compat.supports_reasoning_effort
        && !binary_replaces_effort
        && let Some(effort) = &reasoning.effort
    {
        params.insert("reasoning_effort".to_string(), json!(effort));
    }
    if compat.cache_control_format.as_deref() == Some("anthropic") {
        apply_anthropic_cache_control(
            &mut params,
            cache_control,
            &cache_opt_outs,
            mark_tools,
            !compat.requires_string_content,
        );
    }
    let has_tools = matches!(params.get("tools"), Some(Value::Array(tools)) if !tools.is_empty());
    if has_tools && is_known_completions_endpoint(model) {
        // Native Chat Completions rejects tools with enabled GPT-5.6 reasoning, and rejects the
        // effort field entirely for GPT-5.4 Mini and GPT-5.5 tools.
        if is_gpt_56(model) {
            params.insert("reasoning_effort".to_string(), json!("none"));
        } else if is_gpt_54_mini(model) || is_gpt_55(model) {
            params.remove("reasoning_effort");
        }
    }
    Ok(CompletionsRequest {
        payload: params,
        compat,
        emit_reasoning,
        promote_thinking_only_answer: false,
        headers: Vec::new(),
        stream_timeouts: None,
    })
}

/// OpenAI's own Chat Completions endpoints, including Azure's.
fn is_known_completions_endpoint(model: &CompletionsModel) -> bool {
    if model.base_url.trim().is_empty()
        || is_native_openai_endpoint(&model.provider, &model.base_url)
    {
        return true;
    }
    if matches!(
        model.endpoint.class.as_str(),
        "openai-public" | "azure-openai"
    ) {
        return true;
    }
    Url::parse(&model.base_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_lowercase))
        .is_some_and(|host| {
            // Chat Completions also takes Azure AI Foundry hosts.
            host.ends_with(".openai.azure.com")
                || host.ends_with(".services.ai.azure.com")
                || host.ends_with(".cognitiveservices.azure.com")
        })
}

fn normalized_model_name(value: &str) -> String {
    static DATED: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"-\d{4}-\d{2}-\d{2}$").ok());
    let value = value.to_lowercase();
    DATED.as_ref().map_or(value.clone(), |dated| {
        dated.replace(&value, "").into_owned()
    })
}

fn id_or_name_matches(model: &CompletionsModel, id_pattern: &str, name_pattern: &str) -> bool {
    let id = normalized_model_name(&model.id);
    let name = normalized_model_name(&model.name);
    Regex::new(id_pattern).is_ok_and(|pattern| pattern.is_match(&id))
        || Regex::new(name_pattern).is_ok_and(|pattern| pattern.is_match(&name))
}

fn is_gpt_56(model: &CompletionsModel) -> bool {
    id_or_name_matches(model, r"^gpt-5\.6(?:-|$)", r"^gpt-5\.6(?:\s|\(|-|$)")
}

fn is_gpt_55(model: &CompletionsModel) -> bool {
    id_or_name_matches(model, r"^gpt-5\.5(?:-|$)", r"^gpt-5\.5(?:\s|\(|-|$)")
}

fn is_gpt_54_mini(model: &CompletionsModel) -> bool {
    Regex::new(r"^gpt-5\.4-mini(?:-|$)")
        .is_ok_and(|pattern| pattern.is_match(&normalized_model_name(&model.id)))
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
