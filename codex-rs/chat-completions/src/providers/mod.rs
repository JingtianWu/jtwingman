//! Each provider's wrapper around the transport. A wrapper may change the model and options before
//! the request is built, patch the built payload, and finish it after every later adjustment.
//! Wrappers see the conversation's level (`thinking_level`) and the transport's (`reasoning`).

mod baseten;
mod generic;
pub mod lmstudio;
mod moonshot;
mod opencode_go;
mod proxy;
mod qwen;
mod self_hosted;
mod shared;
mod tool_schemas;
mod venice;

use std::time::Duration;

use codex_protocol::conversation::Context;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

pub(crate) use opencode_go::STALLED_STREAM_ERROR_MESSAGE;
pub(crate) use opencode_go::StreamTimeouts;
pub use self_hosted::is_vllm_nemotron_thinking_model;
use shared::completions_thinking_off;
use shared::deepseek_v4_effort;
use shared::deepseek_v4_thinking;
pub(crate) use tool_schemas::normalize_tool_schemas;

use crate::budget::BuildError;
use crate::model::CompletionsModel;
use crate::request::RequestOptions;
use crate::thinking_profile::glm_effort_version;
use crate::thinking_profile::is_deepseek_v4_model_id;
use crate::thinking_profile::is_fireworks_kimi_model_id;
use crate::thinking_profile::is_mimo_reasoning_model_id;

/// Changes the provider makes to the model and options before the request is built.
pub(crate) fn prepare(model: &mut CompletionsModel, options: &mut RequestOptions) {
    match model.provider.as_str() {
        "baseten" => baseten::prepare(model, options),
        "lmstudio" => lmstudio::prepare(model),
        "moonshot" => moonshot::prepare(model, options),
        _ => {}
    }
}

/// The provider's payload adjustments, then the generic ones. Returns whether a reply given
/// only as reasoning becomes the answer.
pub(crate) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    context: &Context,
    options: &RequestOptions,
) -> bool {
    // Most wrappers read the transport's level first.
    let level = options
        .reasoning
        .as_deref()
        .or(options.thinking_level.as_deref());
    let handled = provider_patch(params, model, context, options);
    generic::patch(params, model, level, handled);
    !handled && generic::answers_in_reasoning(model)
}

/// The provider's wrapper; returns whether the provider has one for the model.
fn provider_patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    context: &Context,
    options: &RequestOptions,
) -> bool {
    let conversation_level = options.thinking_level.as_deref();
    let level = options.reasoning.as_deref().or(conversation_level);
    match model.provider.as_str() {
        "baseten" => baseten::patch(params, model, options.reasoning.as_deref()),
        "cohere" => proxy::cohere(params),
        "deepinfra" => proxy::deepinfra(params, model, conversation_level, options.cache_retention),
        "deepseek" => {
            if is_deepseek_v4_model_id(&model.id) {
                deepseek_v4_thinking(params, level, deepseek_v4_effort);
            }
        }
        "xiaomi" | "xiaomi-token-plan" => {
            if is_mimo_reasoning_model_id(&model.id) {
                deepseek_v4_thinking(params, level, deepseek_v4_effort);
            }
        }
        "fireworks" | "fireworks-ai" if is_fireworks_kimi_model_id(&model.id) => {
            // Fireworks Kimi shows its reasoning as content unless thinking is off.
            params.insert("thinking".to_string(), json!({ "type": "disabled" }));
            for field in ["reasoning", "reasoning_effort", "reasoningEffort"] {
                params.remove(field);
            }
        }
        // Groq's wrapper recovers oversized requests only for a discovered output limit, which
        // JT's static catalog never has.
        "groq" => {}
        "kilocode" => proxy::kilocode(params, model, conversation_level),
        // Thinking off rewrites the effort the transport defaulted for binary-thinking servers.
        "lmstudio" => completions_thinking_off(params, model, level),
        "longcat" => {
            let kind = if conversation_level == Some("off") {
                "disabled"
            } else {
                "enabled"
            };
            params.insert("thinking".to_string(), json!({ "type": kind }));
            params.remove("reasoning_effort");
        }
        "moonshot" => moonshot::patch(params, model, conversation_level),
        "opencode" => {
            if model.id == "kimi-k3" {
                completions_thinking_off(params, model, level);
            }
        }
        "opencode-go" => opencode_go::patch(params, model, level),
        "qwen" | "qwen-token-plan" => qwen::patch(params, model, options),
        "tencent-tokenhub" | "tencent-tokenplan" => {
            if model.id == "hy3" {
                tencent_hy3_effort(params, level);
            }
        }
        "venice" => venice::patch(params, model, context),
        "zai" => zai(params, model, conversation_level),
        "llama-cpp" => self_hosted::patch(params, model, options),
        "vllm" => {
            self_hosted::patch(params, model, options);
            // vLLM's wrapper exists only for Nemotron with thinking off (and Qwen formats JT
            // has no setting for).
            return conversation_level == Some("off") && is_vllm_nemotron_thinking_model(&model.id);
        }
        _ => return false,
    }
    true
}

/// The provider's last adjustments, after every other one.
pub(crate) fn finalize(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    options: &RequestOptions,
) -> Result<(), BuildError> {
    match model.provider.as_str() {
        "moonshot" => moonshot::finalize(params, model)?,
        "kilocode" => proxy::kilocode_finalize(params),
        "qwen" | "qwen-token-plan" => qwen::finalize(params, model, options),
        _ => {}
    }
    Ok(())
}

/// Headers the provider adds to the request.
pub(crate) fn headers(
    model: &CompletionsModel,
    session_id: Option<&str>,
) -> Vec<(&'static str, String)> {
    match (model.provider.as_str(), session_id) {
        ("opencode-go", Some(session_id)) => opencode_go::session_header(model, session_id)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn stream_timeouts(
    model: &CompletionsModel,
    request_timeout: Option<Duration>,
) -> Option<StreamTimeouts> {
    (model.provider == "opencode-go").then(|| opencode_go::stream_timeouts(request_timeout))
}

/// Tencent's Hy3 takes two effort rungs.
fn tencent_hy3_effort(params: &mut Map<String, Value>, level: Option<&str>) {
    let effort = match level.map(|level| level.trim().to_lowercase()).as_deref() {
        Some("off" | "none") => "none",
        Some("minimal" | "low" | "medium" | "high" | "xhigh") => "high",
        _ => return,
    };
    params.insert("reasoning_effort".to_string(), json!(effort));
}

/// Z.AI streams tool calls, takes GLM 5.2 and 5.3's effort ladders and turns thinking off when
/// asked.
fn zai(params: &mut Map<String, Value>, model: &CompletionsModel, level: Option<&str>) {
    params.insert("tool_stream".to_string(), json!(true));
    let effort = glm_effort_version(&model.id).and_then(|version| {
        Some(match (version, level?) {
            ("5.3", "off" | "minimal" | "low") => "low",
            ("5.3", "medium" | "high") => "high",
            ("5.3", "xhigh" | "adaptive" | "max") => "max",
            ("5.2", "low" | "medium" | "high" | "adaptive") => "high",
            ("5.2", "xhigh" | "max") => "max",
            _ => return None,
        })
    });
    match effort {
        Some(effort) => {
            params.insert("reasoning_effort".to_string(), json!(effort));
        }
        None if level == Some("off") => {
            params.insert("thinking".to_string(), json!({ "type": "disabled" }));
        }
        None => {}
    }
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
