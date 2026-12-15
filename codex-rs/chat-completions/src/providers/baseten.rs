//! Baseten's chat-template thinking switch.

use serde_json::Map;
use serde_json::Value;

use super::shared::ReplayOptions;
use super::shared::normalize_reasoning_replay;
use crate::model::CompletionsModel;
use crate::request::RequestOptions;
use crate::thinking_profile::uses_baseten_chat_template_thinking;

/// The level the request is built at: the transport's, else the conversation's (`adaptive` as
/// `max`), else off for a model whose thinking is opt-in.
pub(super) fn prepare(model: &CompletionsModel, options: &mut RequestOptions) {
    let level = options.reasoning.clone().or_else(|| {
        options
            .thinking_level
            .as_deref()
            .map(|level| if level == "adaptive" { "max" } else { level })
            .or_else(|| uses_baseten_chat_template_thinking(&model.id).then_some("off"))
            .map(str::to_string)
    });
    if level.is_some() {
        options.reasoning = level;
    }
}

pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    level: Option<&str>,
) {
    let thinking_enabled = level != Some("off");
    if model
        .id
        .trim()
        .eq_ignore_ascii_case("deepseek-ai/deepseek-v4-pro")
    {
        // DeepSeek reasons by default; only an explicit off may drop its replay metadata.
        normalize_reasoning_replay(
            params,
            &ReplayOptions {
                thinking_enabled,
                strip_assistant_messages_only: true,
                replace_null_reasoning_content: true,
                ..ReplayOptions::default()
            },
        );
    }
    if uses_baseten_chat_template_thinking(&model.id) {
        let mut args = match params.remove("chat_template_args") {
            Some(Value::Object(existing)) => existing,
            _ => Map::new(),
        };
        args.insert("enable_thinking".to_string(), Value::Bool(thinking_enabled));
        params.insert("chat_template_args".to_string(), Value::Object(args));
    }
}
