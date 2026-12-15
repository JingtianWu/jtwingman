//! The adjustments every Chat Completions model's request takes after its provider's own: the
//! model's string-content, strict-key and no-tools flags; DeepSeek V4 and MiMo thinking for routes
//! no provider wrapper handled, and DeepSeek V4's sanitizer for routes that reject its fields; and
//! `store` dropped off OpenAI's own routes.

use serde_json::Map;
use serde_json::Value;

use super::shared::deepseek_v4_effort;
use super::shared::deepseek_v4_thinking;
use crate::compat::resolve_compat;
use crate::compat::uses_native_openai_route;
use crate::model::CompletionsModel;
use crate::replay::flatten_to_string_content;
use crate::replay::strip_to_role_content;

/// The model id DeepSeek V4 and MiMo are matched by: lowercase, without a `:` suffix or a
/// vendor path.
fn candidate_id(model_id: &str) -> String {
    let id = model_id.trim().to_lowercase();
    let id = id.split(':').next().unwrap_or_default();
    id.rsplit('/').next().unwrap_or_default().to_string()
}

fn is_deepseek_v4(model: &CompletionsModel) -> bool {
    matches!(
        candidate_id(&model.id).as_str(),
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-pro"
    )
}

fn is_microsoft_foundry(provider: &str) -> bool {
    let provider = provider.trim().to_lowercase();
    provider == "microsoft-foundry" || provider.starts_with("microsoft-foundry-")
}

/// DeepSeek's own `thinking` field, unless the model's format says otherwise.
fn native_thinking_allowed(model: &CompletionsModel) -> bool {
    match model.compat_str("thinkingFormat") {
        Some(format) => format == "deepseek",
        None => !matches!(
            resolve_compat(model).thinking_format.as_str(),
            "openrouter" | "together" | "zai"
        ),
    }
}

fn is_mimo_reasoning(model: &CompletionsModel) -> bool {
    matches!(
        candidate_id(&model.id).as_str(),
        "mimo-v2-pro"
            | "mimo-v2-omni"
            | "mimo-v2.5"
            | "mimo-v2.5-pro"
            | "mimo-v2.6-flash"
            | "mimo-v2.6-pro"
            | "mimo-v2.6-pro-ultraspeed"
    )
}

/// Legacy MiMo V2 can answer in its reasoning alone; that reasoning becomes the answer.
pub(crate) fn answers_in_reasoning(model: &CompletionsModel) -> bool {
    matches!(
        candidate_id(&model.id).as_str(),
        "mimo-v2-pro" | "mimo-v2-omni"
    )
}

fn strip_reasoning_content(params: &mut Map<String, Value>) {
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
        for message in messages.iter_mut().filter_map(Value::as_object_mut) {
            message.remove("reasoning_content");
        }
    }
}

/// Applies the wrappers after the provider's; `handled` says a provider wrapper took the model.
pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
    handled: bool,
) {
    if let Some(Value::Array(messages)) = params.get_mut("messages") {
        if model.compat_bool("requiresStringContent") == Some(true) {
            *messages = flatten_to_string_content(std::mem::take(messages));
        }
        if model.compat_bool("strictMessageKeys") == Some(true) {
            *messages = strip_to_role_content(std::mem::take(messages));
        }
    }
    if model.compat_bool("supportsTools") == Some(false) {
        for field in ["tools", "tool_choice", "parallel_tool_calls"] {
            params.remove(field);
        }
    }
    if !handled {
        let deepseek_v4 = is_deepseek_v4(model);
        if deepseek_v4 && !is_microsoft_foundry(&model.provider) && native_thinking_allowed(model) {
            deepseek_v4_thinking(params, level, deepseek_v4_effort);
        }
        if deepseek_v4 && (is_microsoft_foundry(&model.provider) || !native_thinking_allowed(model))
        {
            params.remove("thinking");
            strip_reasoning_content(params);
        }
        // MiMo reached through a provider of its own takes DeepSeek's reasoning format.
        if is_mimo_reasoning(model) {
            deepseek_v4_thinking(params, level, deepseek_v4_effort);
        }
    }
    if !uses_native_openai_route(model) {
        params.remove("store");
    }
}
