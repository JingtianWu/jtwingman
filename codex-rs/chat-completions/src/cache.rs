//! Prompt caching on Chat Completions endpoints: the cache key and lifetime fields, and
//! Anthropic-style cache markers.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::compat::Compat;
use crate::compat::is_native_openai_endpoint;
use crate::model::CompletionsModel;

/// Prompt cache keys are capped at 64 characters.
const PROMPT_CACHE_KEY_MAX_LENGTH: usize = 64;
/// Models whose native endpoint keeps prompt caches for 24 hours on request.
const EXTENDED_RETENTION_MODELS: [&str; 12] = [
    "gpt-5.5",
    "gpt-5.5-pro",
    "gpt-5.4",
    "gpt-5.2",
    "gpt-5.1-codex-max",
    "gpt-5.1",
    "gpt-5.1-codex",
    "gpt-5.1-codex-mini",
    "gpt-5.1-chat-latest",
    "gpt-5",
    "gpt-5-codex",
    "gpt-4.1",
];

/// How long the provider should keep the prompt cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheRetention {
    None,
    #[default]
    Short,
    Long,
}

/// The prompt cache key for a conversation, unless caching is off.
pub(crate) fn prompt_cache_key(
    session_id: Option<&str>,
    retention: CacheRetention,
) -> Option<String> {
    if retention == CacheRetention::None {
        return None;
    }
    session_id.map(|key| key.chars().take(PROMPT_CACHE_KEY_MAX_LENGTH).collect())
}

/// The documented cache lifetime fields, for long retention.
pub(crate) fn prompt_cache_params(
    model: &CompletionsModel,
    retention: CacheRetention,
    compat: &Compat,
) -> Map<String, Value> {
    static VERSION: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^gpt-(\d+)(?:\.(\d+))?(?:-|$)").ok());
    static DATED: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"-\d{4}-\d{2}-\d{2}$").ok());
    let mut params = Map::new();
    if retention != CacheRetention::Long
        || !compat.supports_prompt_cache_key
        || !compat.supports_long_cache_retention
    {
        return params;
    }
    // GPT-5.6 and later replace legacy retention.
    let version = VERSION
        .as_ref()
        .and_then(|version| version.captures(&model.id))
        .map(|captures| {
            let number = |index| {
                captures
                    .get(index)
                    .and_then(|value| value.as_str().parse::<u64>().ok())
            };
            (number(1).unwrap_or(0), number(2))
        });
    if let Some((major, minor)) = version
        && (major > 5 || (major == 5 && minor.is_some_and(|minor| minor >= 6)))
    {
        params.insert("prompt_cache_options".to_string(), json!({ "ttl": "30m" }));
        return params;
    }
    let undated = DATED.as_ref().map_or_else(
        || model.id.clone(),
        |dated| dated.replace(&model.id, "").into_owned(),
    );
    if !is_native_openai_endpoint(&model.provider, &model.base_url)
        || EXTENDED_RETENTION_MODELS.contains(&undated.as_str())
    {
        params.insert("prompt_cache_retention".to_string(), json!("24h"));
    }
    params
}

/// Anthropic-style cache markers for endpoints that take them.
pub(crate) fn resolve_cache_control(
    compat: &Compat,
    retention: CacheRetention,
    open_router_route: bool,
) -> Option<Value> {
    if compat.cache_control_format.as_deref() != Some("anthropic")
        || retention == CacheRetention::None
    {
        return None;
    }
    let long = retention == CacheRetention::Long
        && compat.supports_long_cache_retention
        && (open_router_route || compat.configured_supports_long_cache_retention == Some(true));
    Some(if long {
        json!({ "type": "ephemeral", "ttl": "1h" })
    } else {
        json!({ "type": "ephemeral" })
    })
}

/// Marks the last tool, the system prompt and the latest user or tool turn that may anchor the
/// cache: at most three breakpoints, replacing any already present.
pub(crate) fn apply_anthropic_cache_control(
    params: &mut Map<String, Value>,
    cache_control: Option<Value>,
    cache_opt_outs: &HashSet<usize>,
    mark_tools: bool,
    mark_messages: bool,
) {
    if let Some(Value::Array(tools)) = params.get_mut("tools") {
        for tool in tools.iter_mut().filter_map(Value::as_object_mut) {
            tool.remove("cache_control");
        }
    }
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
        for message in messages {
            if let Some(Value::Array(blocks)) = message.get_mut("content") {
                for block in blocks.iter_mut().filter_map(Value::as_object_mut) {
                    block.remove("cache_control");
                }
            }
        }
    }
    let Some(cache_control) = cache_control else {
        return;
    };
    let mark_text = |message: &mut Value| -> bool {
        if let Some(content) = message.get_mut("content")
            && let Value::String(text) = content
            && !text.is_empty()
        {
            *content = json!([{ "type": "text", "text": text }]);
        }
        let Some(Value::Array(blocks)) = message.get_mut("content") else {
            return false;
        };
        for block in blocks.iter_mut().rev() {
            let Some(block) = block.as_object_mut() else {
                continue;
            };
            let is_text = block.get("type").and_then(Value::as_str) == Some("text")
                && block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty());
            if is_text {
                block.insert("cache_control".to_string(), cache_control.clone());
                return true;
            }
        }
        false
    };
    if mark_tools
        && let Some(Value::Array(tools)) = params.get_mut("tools")
        && let Some(Value::Object(last)) = tools.last_mut()
    {
        last.insert("cache_control".to_string(), cache_control.clone());
    }
    // String-only endpoints cannot carry block markers.
    if !mark_messages {
        return;
    }
    let Some(Value::Array(messages)) = params.get_mut("messages") else {
        return;
    };
    let role = |message: &Value| {
        message
            .get("role")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    if let Some(system) = messages
        .iter_mut()
        .find(|message| matches!(role(message).as_deref(), Some("system" | "developer")))
    {
        mark_text(system);
    }
    for (index, message) in messages.iter_mut().enumerate().rev() {
        if !cache_opt_outs.contains(&index)
            && matches!(role(message).as_deref(), Some("user" | "tool"))
            && mark_text(message)
        {
            return;
        }
    }
}
