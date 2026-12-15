//! Qwen Cloud's and its Token Plan's thinking controls.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::shared::ReplayOptions;
use super::shared::normalize_reasoning_replay;
use super::shared::set_qwen_chat_template_thinking;
use crate::model::CompletionsModel;
use crate::request::RequestOptions;
use crate::thinking_profile::is_qwen_4_model_id;
use crate::thinking_profile::is_qwen_38_model_id;

/// The model family whose request contract the Token Plan enforces.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contract {
    Qwen4,
    Qwen38,
    DeepSeekV4,
    Kimi,
    Glm { supports_max: bool },
}

/// Token Plan models that always reason.
fn is_thinking_only(model_id: &str) -> bool {
    let id = model_id.trim().to_lowercase();
    id == "minimax-m2.5" || id.starts_with("kimi-k2.7-code")
}

fn contract(provider: &str, model_id: &str) -> Option<Contract> {
    if is_qwen_4_model_id(model_id) {
        return Some(Contract::Qwen4);
    }
    if is_qwen_38_model_id(model_id) {
        return Some(Contract::Qwen38);
    }
    if provider != "qwen-token-plan" {
        return None;
    }
    let id = model_id.trim().to_lowercase();
    if id.starts_with("deepseek-v4") {
        Some(Contract::DeepSeekV4)
    } else if id.starts_with("kimi-") {
        Some(Contract::Kimi)
    } else if id.starts_with("glm-") {
        Some(Contract::Glm {
            supports_max: id == "glm-5.2",
        })
    } else {
        None
    }
}

/// A known level, `none` as `off`; anything else falls back.
fn normalize_level<'a>(raw: Option<&str>, fallback: Option<&'a str>) -> Option<&'a str> {
    let Some(raw) = raw else {
        return fallback;
    };
    match raw.trim().to_lowercase().as_str() {
        "none" | "off" => Some("off"),
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => fallback,
    }
}

/// The level asked for: the transport's, else the conversation's, which is also the fallback.
fn requested_level(options: &RequestOptions) -> Option<&str> {
    let conversation = options.thinking_level.as_deref();
    normalize_level(options.reasoning.as_deref().or(conversation), conversation)
}

/// Whether the request asks for thinking; it does unless it turns it off.
fn thinking_enabled(options: &RequestOptions) -> bool {
    let raw = options
        .reasoning
        .as_deref()
        .or(options.thinking_level.as_deref())
        .unwrap_or("high")
        .trim()
        .to_lowercase();
    raw != "off" && raw != "none"
}

fn patch_qwen_4(params: &mut Map<String, Value>, level: Option<&str>, enabled: bool) {
    patch_qwen_effort(
        params,
        enabled,
        match level {
            Some("minimal" | "low") => "low",
            Some("xhigh" | "max") => "xhigh",
            _ => "high",
        },
    );
}

fn patch_qwen_38(params: &mut Map<String, Value>, level: Option<&str>, enabled: bool) {
    patch_qwen_effort(
        params,
        enabled,
        match level {
            Some("minimal" | "low") => "low",
            Some("medium") => "medium",
            _ => "xhigh",
        },
    );
}

fn patch_qwen_effort(params: &mut Map<String, Value>, enabled: bool, effort: &str) {
    params.remove("thinking");
    // An explicit token budget owns reasoning depth; Qwen rejects it with an effort.
    if !enabled || params.contains_key("thinking_budget") {
        params.remove("reasoning_effort");
        return;
    }
    params.insert("reasoning_effort".to_string(), json!(effort));
}

fn patch_deepseek_v4(params: &mut Map<String, Value>, level: Option<&str>, enabled: bool) {
    params.remove("thinking");
    if !enabled {
        params.remove("reasoning_effort");
        normalize_reasoning_replay(params, &ReplayOptions::default());
        return;
    }
    let effort = if matches!(level, Some("xhigh" | "max")) {
        "max"
    } else {
        "high"
    };
    params.insert("reasoning_effort".to_string(), json!(effort));
    normalize_reasoning_replay(
        params,
        &ReplayOptions {
            thinking_enabled: true,
            ..ReplayOptions::default()
        },
    );
}

fn patch_kimi(params: &mut Map<String, Value>, enabled: bool) {
    params.remove("thinking");
    params.remove("reasoning_effort");
    if enabled {
        normalize_reasoning_replay(
            params,
            &ReplayOptions {
                thinking_enabled: true,
                tool_calling_turns_only: true,
                ..ReplayOptions::default()
            },
        );
    }
}

fn patch_glm(
    params: &mut Map<String, Value>,
    level: Option<&str>,
    enabled: bool,
    supports_max: bool,
) {
    params.remove("thinking");
    if !enabled {
        params.remove("reasoning_effort");
        return;
    }
    let effort = match level {
        Some(level @ ("minimal" | "low" | "medium" | "high" | "xhigh")) => level,
        Some("max") if supports_max => "max",
        Some("max") => "xhigh",
        _ => {
            params.remove("reasoning_effort");
            return;
        }
    };
    params.insert("reasoning_effort".to_string(), json!(effort));
}

/// How the wrapper treats one request.
struct Plan {
    contract: Option<Contract>,
    /// The Token Plan's constraints are enforced again after every other adjustment.
    wire_constraints: bool,
    force_thinking: bool,
}

fn plan(model: &CompletionsModel) -> Option<Plan> {
    if !matches!(model.provider.as_str(), "qwen" | "qwen-token-plan") {
        return None;
    }
    let contract = contract(&model.provider, &model.id);
    let wire_constraints = (model.provider == "qwen-token-plan"
        || contract == Some(Contract::Qwen38))
        && model.compat_str("thinkingFormat").is_none();
    let force_thinking = wire_constraints && is_thinking_only(&model.id);
    (model.reasoning || force_thinking).then_some(Plan {
        contract,
        wire_constraints,
        force_thinking,
    })
}

/// Patches the payload with the model's thinking controls.
pub(super) fn patch(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    options: &RequestOptions,
) {
    let Some(plan) = plan(model) else {
        return;
    };
    let level = requested_level(options);
    let enabled = plan.force_thinking || thinking_enabled(options);
    let format = model.compat_str("thinkingFormat");
    if format == Some("qwen-chat-template") {
        set_qwen_chat_template_thinking(params, enabled);
        params.remove("enable_thinking");
    } else {
        params.insert("enable_thinking".to_string(), json!(enabled));
    }
    match plan.contract {
        Some(Contract::Qwen4) if format.is_none() => patch_qwen_4(params, level, enabled),
        Some(Contract::Qwen38) if format.is_none() => patch_qwen_38(params, level, enabled),
        Some(Contract::DeepSeekV4) => patch_deepseek_v4(params, level, enabled),
        // The final constraints own Kimi's replay; this pass strips generic fields.
        Some(Contract::Kimi) => patch_kimi(params, false),
        Some(Contract::Glm { supports_max }) => patch_glm(params, level, enabled, supports_max),
        _ => {
            params.remove("reasoning_effort");
        }
    }
    params.remove("reasoningEffort");
    params.remove("reasoning");
}

/// A tool choice thinking accepts, or thinking given up for a pinned tool. Returns whether thinking
/// stays on.
fn thinking_tool_choice(params: &mut Map<String, Value>, enabled: bool, force: bool) -> bool {
    if !enabled {
        return false;
    }
    let choice_type = params
        .get("tool_choice")
        .and_then(|choice| choice.get("type"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(kind @ ("auto" | "none")) = choice_type.as_deref() {
        params.insert("tool_choice".to_string(), json!(kind));
        return true;
    }
    let compatible = match params.get("tool_choice") {
        None | Some(Value::Null) => true,
        Some(choice) => matches!(choice.as_str(), Some("auto" | "none")),
    };
    if compatible {
        return true;
    }
    if !force && matches!(choice_type.as_deref(), Some("tool" | "function")) {
        params.insert("enable_thinking".to_string(), json!(false));
        return false;
    }
    params.insert("tool_choice".to_string(), json!("auto"));
    true
}

/// The Token Plan's wire constraints, after every other adjustment.
pub(super) fn finalize(
    params: &mut Map<String, Value>,
    model: &CompletionsModel,
    options: &RequestOptions,
) {
    let Some(plan) = plan(model).filter(|plan| plan.wire_constraints) else {
        return;
    };
    let force = plan.force_thinking;
    let requested_level = requested_level(options);
    let requested_enabled = force || thinking_enabled(options);
    let payload_thinking = params.get("enable_thinking").and_then(Value::as_bool);
    let mut enabled = force || payload_thinking.unwrap_or(requested_enabled);
    let raw_level: Option<String> = match params.get("reasoning_effort").and_then(Value::as_str) {
        Some(effort) => Some(effort.to_string()),
        None if payload_thinking.is_some() => None,
        None => requested_level.map(str::to_string),
    };
    if !force
        && (raw_level.as_deref() == Some("off")
            || (matches!(plan.contract, Some(Contract::Qwen4 | Contract::Qwen38))
                && raw_level.as_deref() == Some("none")))
    {
        enabled = false;
    }
    params.insert("enable_thinking".to_string(), json!(enabled));
    let enabled = thinking_tool_choice(params, enabled, force);
    let level = normalize_level(raw_level.as_deref(), None);
    match plan.contract {
        Some(Contract::Qwen4) => patch_qwen_4(params, level, enabled),
        Some(Contract::Qwen38) => patch_qwen_38(params, level, enabled),
        Some(Contract::DeepSeekV4) => patch_deepseek_v4(params, level, enabled),
        Some(Contract::Kimi) => patch_kimi(params, enabled),
        Some(Contract::Glm { supports_max }) => {
            if matches!(params.get("tools"), Some(Value::Array(tools)) if !tools.is_empty()) {
                params.insert("tool_stream".to_string(), json!(true));
            }
            if raw_level.as_deref() == Some("none") && enabled {
                params.remove("thinking");
            } else {
                patch_glm(params, level, enabled, supports_max);
            }
        }
        None => {
            params.remove("thinking");
            params.remove("reasoning_effort");
        }
    }
    params.remove("reasoningEffort");
    params.remove("reasoning");
}
