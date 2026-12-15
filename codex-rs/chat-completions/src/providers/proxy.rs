//! Request adjustments of providers that route to other vendors' models: DeepInfra, Kilo Code and
//! Cohere, with the OpenRouter-style reasoning payload they share.

use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::cache::CacheRetention;
use crate::cache::apply_anthropic_cache_control;
use crate::compat::resolve_compat;
use crate::model::CompletionsModel;
use crate::reasoning::compat_efforts;

/// A proxied xAI model takes no reasoning control.
fn is_proxy_reasoning_unsupported(model_id: &str) -> bool {
    let id = model_id.trim().to_lowercase();
    id.split_once('/')
        .is_some_and(|(vendor, _)| !vendor.is_empty() && vendor == "x-ai")
}

/// The OpenRouter-style `reasoning` object in place of `reasoning_effort`.
fn openrouter_reasoning(params: &mut Map<String, Value>, level: Option<&str>) {
    params.remove("reasoning_effort");
    let Some(level) = level.filter(|level| *level != "off") else {
        return;
    };
    let effort = match level {
        "adaptive" => "medium",
        "max" => "xhigh",
        level => level,
    };
    match params.get_mut("reasoning") {
        Some(Value::Object(reasoning)) => {
            if !reasoning.contains_key("max_tokens") && !reasoning.contains_key("effort") {
                reasoning.insert("effort".to_string(), json!(effort));
            }
        }
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            params.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        Some(Value::String(text)) if text.is_empty() => {
            params.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => {
            params.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        Some(_) => {}
    }
}

pub(super) fn deepinfra(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
    retention: CacheRetention,
) {
    let level = if is_proxy_reasoning_unsupported(&model.id)
        || compat_efforts(model).is_some_and(|efforts| efforts.is_empty())
    {
        None
    } else {
        level
    };
    openrouter_reasoning(params, level);
    // Preserve the managed builder's cache lifetime and transient-message exclusions.
    // The wrapper supplies markers only when the builder has not already shaped them.
    if model.id.to_lowercase().starts_with("anthropic/")
        && resolve_compat(model).cache_control_format.as_deref() != Some("anthropic")
    {
        apply_anthropic_cache_control(
            params,
            (retention != CacheRetention::None).then(|| json!({ "type": "ephemeral" })),
            &HashSet::new(),
            true,
            true,
        );
    }
}

pub(super) fn kilocode(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
) {
    let level = if model.id == "kilo-auto/balanced" || is_proxy_reasoning_unsupported(&model.id) {
        None
    } else {
        level
    };
    openrouter_reasoning(params, level);
}

/// After every other adjustment, Kilo takes `stop` only as a list.
pub(super) fn kilocode_finalize(params: &mut Map<String, Value>) {
    if let Some(Value::String(stop)) = params.get("stop") {
        let stop = stop.clone();
        params.insert("stop".to_string(), json!([stop]));
    }
}

/// Cohere's compatibility API takes instructions as `developer` and chooses tools itself.
pub(super) fn cohere(params: &mut Map<String, Value>) {
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
        for message in messages.iter_mut().filter_map(Value::as_object_mut) {
            if message.get("role").and_then(Value::as_str) == Some("system") {
                message.insert("role".to_string(), json!("developer"));
            }
        }
    }
    params.remove("tool_choice");
}
