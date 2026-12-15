//! How an outgoing conversation's provider-owned fields are replayed: reasoning fields kept only
//! where the provider documents a pass-back contract, Gemini thought signatures on tool calls, and
//! the strict shapes some endpoints require.

use std::collections::HashMap;
use std::sync::LazyLock;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::compat::Compat;
use crate::model::CompletionsModel;
use crate::model::OPENAI_COMPLETIONS_API;

/// The fields an assistant turn's reasoning is replayed in.
pub(crate) const REASONING_REPLAY_FIELDS: [&str; 4] = [
    "reasoning_details",
    "reasoning_content",
    "reasoning",
    "reasoning_text",
];
/// Lets Gemini accept a tool call whose own signature is unavailable.
const GEMINI_THOUGHT_SIGNATURE_VALIDATOR_SKIP: &str = "skip_thought_signature_validator";
/// Models whose `reasoning_content` replay contract holds whatever their route.
const REASONING_CONTENT_REPLAY_MODEL_IDS: [&str; 19] = [
    "deepseek-v4-flash",
    "deepseek-v4-pro",
    "kimi-for-coding",
    "kimi-k2.5",
    "kimi-k2.6",
    "kimi-k2.7-code",
    "kimi-k2.7-code-highspeed",
    "kimi-k3",
    "kimi-k3.1-pro",
    "kimi-k3.1-pro-highspeed",
    "kimi-k2-thinking",
    "kimi-k2-thinking-turbo",
    "mimo-v2-pro",
    "mimo-v2-omni",
    "mimo-v2.5",
    "mimo-v2.5-pro",
    "mimo-v2.6-flash",
    "mimo-v2.6-pro",
    "mimo-v2.6-pro-ultraspeed",
];
/// Tier suffixes providers append to otherwise identical model ids.
const REASONING_CONTENT_REPLAY_TIER_SUFFIXES: [&str; 3] = ["-free", "-paid", "-trial"];

fn regex_matches(pattern: &'static LazyLock<Option<Regex>>, text: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(text))
}

fn is_gemini_3_tool_signature_model(model_id: &str) -> bool {
    static PRO: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?:^|/)gemini-(?:3(?:\.\d+)?-pro|pro-latest)(?:-|$)").ok());
    static FLASH: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?:^|/)gemini-(?:3(?:\.\d+)?-flash|flash(?:-lite)?-latest)(?:-|$)").ok()
    });
    let id = model_id.to_lowercase();
    regex_matches(&PRO, &id) || regex_matches(&FLASH, &id)
}

/// A truncated signature (an ellipsis, or base64 of a length no encoder produces).
fn looks_truncated(signature: &str) -> bool {
    static BASE64: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/=]+$").ok());
    signature.contains('\u{2026}')
        || signature.contains("...")
        || (regex_matches(&BASE64, signature) && !signature.chars().count().is_multiple_of(4))
}

/// Google's OpenAI-compatible routes want each replayed tool call's thought signature.
fn inject_tool_call_thought_signatures(
    messages: &mut [Value],
    context: &Context,
    model: &CompletionsModel,
) {
    let google = model.provider == "google"
        || matches!(
            model.endpoint.class.as_str(),
            "google-generative-ai" | "google-vertex"
        );
    if !google {
        return;
    }
    let fallback = is_gemini_3_tool_signature_model(&model.id)
        .then_some(GEMINI_THOUGHT_SIGNATURE_VALIDATOR_SKIP);
    let mut signatures: HashMap<&str, String> = HashMap::new();
    for message in &context.messages {
        let Message::Assistant(assistant) = message else {
            continue;
        };
        let same_route = assistant.api == OPENAI_COMPLETIONS_API
            && assistant.provider == model.provider
            && assistant.model == model.id;
        for block in &assistant.content {
            if let AssistantBlock::ToolCall(call) = block
                && let Some(signature) = call.thought_signature.as_deref().filter(|s| !s.is_empty())
            {
                match (same_route, fallback) {
                    (true, _) => {
                        signatures.insert(&call.id, signature.to_string());
                    }
                    (false, Some(fallback)) => {
                        signatures.insert(&call.id, fallback.to_string());
                    }
                    (false, None) => {}
                }
            }
        }
    }
    if signatures.is_empty() && fallback.is_none() {
        return;
    }
    for message in messages.iter_mut() {
        let Some(Value::Array(tool_calls)) = message.get_mut("tool_calls") else {
            continue;
        };
        for tool_call in tool_calls.iter_mut().filter_map(Value::as_object_mut) {
            let Some(id) = tool_call.get("id").and_then(Value::as_str) else {
                continue;
            };
            let mut signature = signatures
                .get(id)
                .cloned()
                .or_else(|| fallback.map(str::to_string));
            if signature
                .as_deref()
                .is_some_and(|signature| looks_truncated(signature.trim()))
            {
                signature = fallback.map(str::to_string);
            }
            let Some(signature) = signature.filter(|signature| !signature.is_empty()) else {
                continue;
            };
            let extra = tool_call
                .entry("extra_content")
                .or_insert_with(|| json!({}));
            if !extra.is_object() {
                *extra = json!({});
            }
            let google = extra
                .as_object_mut()
                .map(|extra| extra.entry("google").or_insert_with(|| json!({})));
            if let Some(google) = google {
                if !google.is_object() {
                    *google = json!({});
                }
                if let Some(google) = google.as_object_mut() {
                    google.insert("thought_signature".to_string(), json!(signature));
                }
            }
        }
    }
}

fn reasoning_content_model_candidates(model_id: &str) -> Vec<String> {
    let normalized = model_id.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    let final_part = normalized
        .split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(&normalized)
        .to_string();
    let mut candidates = vec![final_part.clone()];
    let colon_parts: Vec<&str> = final_part
        .split(':')
        .filter(|part| !part.is_empty())
        .collect();
    if colon_parts.len() > 1 {
        candidates.push(colon_parts[0].to_string());
        candidates.push(colon_parts[colon_parts.len() - 1].to_string());
    }
    for index in 0..candidates.len() {
        let candidate = candidates[index].clone();
        if let Some(stripped) = REASONING_CONTENT_REPLAY_TIER_SUFFIXES
            .iter()
            .find_map(|suffix| {
                (candidate.len() > suffix.len())
                    .then(|| candidate.strip_suffix(suffix))
                    .flatten()
            })
        {
            candidates.push(stripped.to_string());
        }
    }
    let mut unique = Vec::new();
    for candidate in candidates
        .into_iter()
        .filter(|candidate| !candidate.is_empty())
    {
        if !unique.contains(&candidate) {
            unique.push(candidate);
        }
    }
    unique
}

/// OpenRouter's Anthropic and xAI routes reject replayed reasoning.
fn preserves_open_router_reasoning(model: &CompletionsModel) -> bool {
    if model.provider != "openrouter" {
        return true;
    }
    let id = model.id.trim().to_lowercase();
    !(id.starts_with("anthropic/") || id.starts_with("x-ai/"))
}

fn preserves_reasoning_content(model: &CompletionsModel, compat: &Compat) -> bool {
    let trusted_metadata = model.reasoning
        && model.provider.trim().to_lowercase() != "openai"
        && preserves_open_router_reasoning(model);
    compat.requires_reasoning_content_on_assistant_messages
        || matches!(compat.thinking_format.as_str(), "deepseek" | "zai")
        || trusted_metadata
        || reasoning_content_model_candidates(&model.id)
            .iter()
            .any(|candidate| REASONING_CONTENT_REPLAY_MODEL_IDS.contains(&candidate.as_str()))
}

fn sanitize_open_router_fields(record: &mut Map<String, Value>) {
    match record.get("reasoning_details").cloned() {
        Some(Value::String(details)) => {
            if !details.is_empty() && !record.get("reasoning").is_some_and(Value::is_string) {
                record.insert("reasoning".to_string(), Value::String(details));
            }
            record.remove("reasoning_details");
        }
        Some(Value::Array(_)) | None => {}
        Some(_) => {
            record.remove("reasoning_details");
        }
    }
    // Empty reasoning artifacts are rejected by OpenRouter and DeepSeek replay.
    for field in ["reasoning", "reasoning_content"] {
        if record
            .get(field)
            .is_some_and(|value| value.as_str().is_none_or(str::is_empty))
        {
            record.remove(field);
        }
    }
    if let Some(Value::String(text)) = record.get("reasoning_text").cloned()
        && !text.is_empty()
        && !record.get("reasoning").is_some_and(Value::is_string)
        && !record
            .get("reasoning_content")
            .is_some_and(Value::is_string)
    {
        record.insert("reasoning".to_string(), Value::String(text));
    }
    record.remove("reasoning_text");
}

/// Keeps the provider-owned replay fields its contract documents and strips the rest.
pub(crate) fn apply_completions_replay(
    messages: &mut [Value],
    context: &Context,
    model: &CompletionsModel,
    compat: &Compat,
) {
    inject_tool_call_thought_signatures(messages, context, model);
    let preserve_open_router =
        compat.thinking_format == "openrouter" && preserves_open_router_reasoning(model);
    let preserve_reasoning_content = preserves_reasoning_content(model, compat);
    for record in messages.iter_mut().filter_map(Value::as_object_mut) {
        if record.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if preserve_open_router {
            sanitize_open_router_fields(record);
        } else if preserve_reasoning_content {
            if record
                .get("reasoning_content")
                .is_some_and(|value| !value.is_string())
            {
                record.remove("reasoning_content");
            }
            for field in ["reasoning_details", "reasoning", "reasoning_text"] {
                record.remove(field);
            }
        } else {
            for field in REASONING_REPLAY_FIELDS {
                record.remove(field);
            }
        }
    }
}

/// Messages with only their role and content, for endpoints that reject other keys.
pub(crate) fn strip_to_role_content(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .map(|message| match message {
            Value::Object(record) => {
                let mut stripped = Map::new();
                for key in ["role", "content"] {
                    if let Some(value) = record.get(key) {
                        stripped.insert(key.to_string(), value.clone());
                    }
                }
                Value::Object(stripped)
            }
            other => other,
        })
        .collect()
}

/// Text-only content arrays as newline-joined strings, for endpoints that take only strings.
pub(crate) fn flatten_to_string_content(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .map(|mut message| {
            let flattened = message
                .get("content")
                .and_then(Value::as_array)
                .and_then(|parts| {
                    parts
                        .iter()
                        .map(|part| {
                            (part.get("type").and_then(Value::as_str) == Some("text"))
                                .then(|| part.get("text").and_then(Value::as_str))
                                .flatten()
                        })
                        .collect::<Option<Vec<&str>>>()
                        .map(|texts| texts.join("\n"))
                });
            if let (Some(text), Some(record)) = (flattened, message.as_object_mut()) {
                record.insert("content".to_string(), Value::String(text));
            }
            message
        })
        .collect()
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
