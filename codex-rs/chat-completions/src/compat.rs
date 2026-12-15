//! What a Chat Completions endpoint accepts: defaults from its endpoint class and provider family,
//! overridden by the model's own compatibility flags.

use serde_json::Value;
use url::Url;

use crate::model::CompletionsModel;

/// Which field carries the output limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxTokensField {
    MaxCompletionTokens,
    MaxTokens,
}

impl MaxTokensField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MaxCompletionTokens => "max_completion_tokens",
            Self::MaxTokens => "max_tokens",
        }
    }
}

/// Which session-affinity headers the request sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAffinity {
    None,
    OpenAi,
    OpenRouter,
}

/// The resolved request behavior for one model on one endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct Compat {
    pub supports_store: bool,
    pub supports_developer_role: bool,
    pub supports_reasoning_effort: bool,
    pub supports_usage_in_streaming: bool,
    pub max_tokens_field: MaxTokensField,
    pub requires_tool_result_name: bool,
    pub requires_assistant_after_tool_result: bool,
    pub requires_thinking_as_text: bool,
    pub requires_reasoning_content_on_assistant_messages: bool,
    /// `openai`, `openrouter`, `deepseek`, `together`, `zai`, `qwen` or `qwen-chat-template`.
    pub thinking_format: String,
    pub open_router_routing: Option<Value>,
    pub zai_tool_stream: bool,
    pub supports_strict_mode: bool,
    /// `anthropic` for endpoints that take Anthropic-style cache markers.
    pub cache_control_format: Option<String>,
    pub session_affinity: SessionAffinity,
    pub supports_prompt_cache_key: bool,
    pub supports_long_cache_retention: bool,
    pub configured_supports_long_cache_retention: Option<bool>,
    /// `reasoning_details` types whose text is visible output, not reasoning.
    pub visible_reasoning_detail_types: Vec<String>,
    /// Content must be plain strings, not text-part arrays.
    pub requires_string_content: bool,
    /// Messages may carry only their role and content.
    pub strict_message_keys: bool,
    /// The request must keep a non-empty user or assistant turn.
    pub requires_non_empty_user_or_assistant_message: bool,
    /// The model takes tools.
    pub supports_tools: bool,
}

/// OpenAI's own endpoint; a configured proxy never counts.
pub fn is_native_openai_endpoint(provider: &str, base_url: &str) -> bool {
    let base_url = base_url.trim();
    if base_url.is_empty() {
        return provider == "openai";
    }
    Url::parse(base_url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host == "api.openai.com" || host.ends_with(".api.openai.com"))
    })
}

/// The endpoint classes of OpenAI's own endpoints.
fn is_known_native_openai_class(class: &str) -> bool {
    matches!(class, "openai-public" | "openai" | "azure-openai")
}

struct Defaults {
    supports_store: bool,
    supports_developer_role: bool,
    supports_reasoning_effort: bool,
    supports_usage_in_streaming: bool,
    max_tokens_field: MaxTokensField,
    thinking_format: &'static str,
    visible_reasoning_detail_types: Vec<String>,
    supports_strict_mode: bool,
    requires_reasoning_content_on_assistant_messages: bool,
    cache_control_format: Option<&'static str>,
    session_affinity_format: SessionAffinity,
    supports_long_cache_retention: bool,
    requires_non_empty_user_or_assistant_message: bool,
}

fn defaults(model: &CompletionsModel) -> Defaults {
    let provider = model.provider.as_str();
    let base_url = model.base_url.as_str();
    let class = model.endpoint.class.as_str();
    let family = model.endpoint.family.as_str();
    let uses_explicit_proxy_like_endpoint =
        class != "default" && !is_known_native_openai_class(class);
    // Users can point a generic provider at Moonshot or DashScope and still need usage.
    let supports_native_streaming_usage = matches!(class, "moonshot-native" | "modelstudio-native");

    let is_default_route = class == "default";
    let default_route_is = |ids: &[&str]| is_default_route && ids.contains(&provider);
    let uses_configured_non_openai_endpoint = class != "default" && class != "openai-public";
    let is_moonshot = family == "moonshot" || class == "moonshot-native";
    let is_moonshot_like = is_moonshot || family == "modelstudio" || class == "modelstudio-native";
    let is_model_studio_like = family == "modelstudio"
        || class == "modelstudio-native"
        || default_route_is(&["dashscope", "modelstudio", "qwen"]);
    let is_zai = class == "zai-native" || default_route_is(&["zai"]);
    let is_deepseek = class == "deepseek-native" || default_route_is(&["deepseek"]);
    let is_together = family == "together"
        || base_url.contains("api.together.ai")
        || base_url.contains("api.together.xyz")
        || default_route_is(&["together"]);
    let is_cloudflare_ai_gateway =
        provider == "cloudflare-ai-gateway" || base_url.contains("gateway.ai.cloudflare.com");
    let is_xiaomi = class == "xiaomi-native" || default_route_is(&["xiaomi"]);
    let is_non_standard = matches!(
        class,
        "cerebras-native"
            | "chutes-native"
            | "deepseek-native"
            | "mistral-public"
            | "opencode-native"
            | "opencode-go-native"
            | "xai-native"
    ) || is_xiaomi
        || is_zai
        || default_route_is(&["cerebras", "chutes", "deepseek", "opencode", "xai"]);
    let is_open_router_like = provider == "openrouter" || class == "openrouter";
    let is_local_endpoint = class == "local";
    let uses_max_tokens = class == "chutes-native"
        || class == "mistral-public"
        || family == "mistral"
        || is_moonshot
        || is_cloudflare_ai_gateway
        || is_zai
        || is_together
        || default_route_is(&["chutes"]);
    let anthropic_routed_model = model.id.to_lowercase().starts_with("anthropic/")
        && (class == "openrouter"
            || (is_default_route && provider == "openrouter")
            || provider == "deepinfra");
    Defaults {
        supports_store: !is_non_standard
            && family != "mistral"
            && !uses_explicit_proxy_like_endpoint,
        supports_developer_role: !is_non_standard
            && !is_moonshot_like
            && !uses_configured_non_openai_endpoint,
        supports_reasoning_effort: !is_zai
            && !is_together
            && family != "mistral"
            && class != "xai-native"
            && !uses_explicit_proxy_like_endpoint,
        supports_usage_in_streaming: model.endpoint.supports_streaming_usage
            || (!is_non_standard
                && (is_local_endpoint
                    || !uses_configured_non_openai_endpoint
                    || supports_native_streaming_usage)),
        max_tokens_field: if uses_max_tokens {
            MaxTokensField::MaxTokens
        } else {
            MaxTokensField::MaxCompletionTokens
        },
        thinking_format: if is_deepseek || is_xiaomi {
            "deepseek"
        } else if is_zai {
            "zai"
        } else if is_together {
            "together"
        } else if is_open_router_like {
            "openrouter"
        } else {
            "openai"
        },
        visible_reasoning_detail_types: if is_open_router_like {
            vec![
                "response.output_text".to_string(),
                "response.text".to_string(),
            ]
        } else {
            Vec::new()
        },
        supports_strict_mode: !is_zai && !uses_configured_non_openai_endpoint,
        requires_reasoning_content_on_assistant_messages: is_deepseek || is_xiaomi,
        cache_control_format: ((is_model_studio_like && class != "custom")
            || anthropic_routed_model)
            .then_some("anthropic"),
        requires_non_empty_user_or_assistant_message: is_model_studio_like,
        session_affinity_format: if is_open_router_like {
            SessionAffinity::OpenRouter
        } else {
            SessionAffinity::OpenAi
        },
        supports_long_cache_retention: !is_model_studio_like
            && provider != "cloudflare-workers-ai"
            && provider != "cloudflare-ai-gateway"
            && family != "together"
            && !base_url.contains("api.cloudflare.com")
            && !base_url.contains("gateway.ai.cloudflare.com")
            && !base_url.contains("api.together.ai")
            && !base_url.contains("api.together.xyz"),
    }
}

/// The endpoint's defaults with the model's own flags applied once on top. OpenAI's own routes:
/// OpenAI on its default URL, or an OpenAI or Azure OpenAI endpoint.
pub(crate) fn uses_native_openai_route(model: &CompletionsModel) -> bool {
    match model.endpoint.class.as_str() {
        "default" => model.provider == "openai",
        class => matches!(class, "openai-public" | "openai" | "azure-openai"),
    }
}

pub fn resolve_compat(model: &CompletionsModel) -> Compat {
    let defaults = defaults(model);
    let configured_str = |key: &str| model.compat_str(key).map(str::to_string);
    let open_router_routing = model.compat.get("openRouterRouting").cloned();
    let session_affinity = if model.compat_bool("sendSessionAffinityHeaders") != Some(true) {
        SessionAffinity::None
    } else if defaults.session_affinity_format == SessionAffinity::OpenRouter
        || model.compat_str("thinkingFormat") == Some("openrouter")
        || open_router_routing.is_some()
    {
        SessionAffinity::OpenRouter
    } else {
        SessionAffinity::OpenAi
    };
    let visible_reasoning_detail_types = match model.compat.get("visibleReasoningDetailTypes") {
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => defaults.visible_reasoning_detail_types,
    };
    Compat {
        supports_store: model
            .compat_bool("supportsStore")
            .unwrap_or(defaults.supports_store),
        supports_developer_role: model
            .compat_bool("supportsDeveloperRole")
            .unwrap_or(defaults.supports_developer_role),
        supports_reasoning_effort: model
            .compat_bool("supportsReasoningEffort")
            .unwrap_or(defaults.supports_reasoning_effort),
        supports_usage_in_streaming: model
            .compat_bool("supportsUsageInStreaming")
            .unwrap_or(defaults.supports_usage_in_streaming),
        max_tokens_field: match model.compat_str("maxTokensField") {
            Some("max_tokens") => MaxTokensField::MaxTokens,
            Some("max_completion_tokens") => MaxTokensField::MaxCompletionTokens,
            _ => defaults.max_tokens_field,
        },
        requires_tool_result_name: model.compat_bool("requiresToolResultName").unwrap_or(false),
        requires_assistant_after_tool_result: model
            .compat_bool("requiresAssistantAfterToolResult")
            .unwrap_or(false),
        requires_thinking_as_text: model.compat_bool("requiresThinkingAsText").unwrap_or(false),
        requires_reasoning_content_on_assistant_messages: model
            .compat_bool("requiresReasoningContentOnAssistantMessages")
            .unwrap_or(defaults.requires_reasoning_content_on_assistant_messages),
        thinking_format: configured_str("thinkingFormat")
            .unwrap_or_else(|| defaults.thinking_format.to_string()),
        open_router_routing,
        zai_tool_stream: model.compat_bool("zaiToolStream").unwrap_or(false),
        supports_strict_mode: model
            .compat_bool("supportsStrictMode")
            .unwrap_or(defaults.supports_strict_mode),
        cache_control_format: configured_str("cacheControlFormat")
            .or_else(|| defaults.cache_control_format.map(str::to_string)),
        session_affinity,
        supports_prompt_cache_key: model
            .compat_bool("supportsPromptCacheKey")
            .unwrap_or_else(|| is_native_openai_endpoint(&model.provider, &model.base_url)),
        supports_long_cache_retention: model
            .compat_bool("supportsLongCacheRetention")
            .unwrap_or(defaults.supports_long_cache_retention),
        configured_supports_long_cache_retention: model.compat_bool("supportsLongCacheRetention"),
        visible_reasoning_detail_types,
        requires_string_content: model.compat_bool("requiresStringContent").unwrap_or(false),
        strict_message_keys: model.compat_bool("strictMessageKeys") == Some(true),
        requires_non_empty_user_or_assistant_message: defaults
            .requires_non_empty_user_or_assistant_message,
        supports_tools: model.compat_bool("supportsTools") != Some(false),
    }
}

#[cfg(test)]
#[path = "compat_tests.rs"]
mod tests;
