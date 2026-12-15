//! Request adjustments particular self-hosted servers need: Qwen chat templates on llama.cpp think
//! unless told not to, and Nemotron on vLLM with thinking off.

use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::shared::set_qwen_chat_template_thinking;
use crate::model::CompletionsModel;
use crate::reasoning::clamp_thinking_level;
use crate::request::RequestOptions;

/// vLLM's Nemotron 3 reasoning models.
pub fn is_vllm_nemotron_thinking_model(model_id: &str) -> bool {
    static NEMOTRON: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)\bnemotron-3(?:[-_](?:nano|super|ultra))?\b").ok());
    NEMOTRON
        .as_ref()
        .is_some_and(|nemotron| nemotron.is_match(model_id))
}

/// Adjusts `params` for the model's server at the transport's level, held to the model's levels.
pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    options: &RequestOptions,
) {
    let level = clamp_thinking_level(model, options.reasoning.as_deref().unwrap_or("high"));
    apply(params, model, level);
}

fn apply(params: &mut Map<String, Value>, model: &CompletionsModel, level: &str) {
    let thinking_off = level.trim().eq_ignore_ascii_case("off");
    match model.provider.as_str() {
        "llama-cpp" if thinking_off => set_qwen_chat_template_thinking(params, false),
        "vllm" if thinking_off && is_vllm_nemotron_thinking_model(&model.id) => {
            // Earlier template arguments win over these defaults.
            let mut kwargs = Map::new();
            kwargs.insert("enable_thinking".to_string(), json!(false));
            kwargs.insert("force_nonempty_content".to_string(), json!(true));
            if let Some(Value::Object(existing)) = params.remove("chat_template_kwargs") {
                kwargs.extend(existing);
            }
            params.insert("chat_template_kwargs".to_string(), Value::Object(kwargs));
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "self_hosted_tests.rs"]
mod tests;
