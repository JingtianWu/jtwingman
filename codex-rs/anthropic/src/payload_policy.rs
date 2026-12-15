//! Prompt caching, server-side fallback and thinking binding for direct Anthropic requests: the
//! cache breakpoints and betas a request carries, its fallback, and the controls that bind replayed
//! thinking.

use std::collections::BTreeSet;
use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::model_contract::resolve_claude_opus5_model_identity;
use crate::model_contract::resolve_claude_sonnet55_model_identity;
use crate::model_contract::supports_claude_adaptive_thinking;
use crate::model_contract::uses_claude_fable5_messages_contract;
use crate::request::AnthropicModel;

const CACHE_CONTROL_LIMIT: usize = 4;
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
/// Anthropic beta that re-serves safety refusals on an allowed fallback model.
pub const SERVER_SIDE_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Lets Anthropic choose the recommended model for each refusal category.
pub const SERVER_SIDE_FALLBACKS: &str = "default";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const DIRECT_API_HOST: &str = "api.anthropic.com";

fn cache_control() -> Value {
    json!({ "type": "ephemeral" })
}

/// Whether the request goes straight to Anthropic's public API, where the betas this adapter
/// relies on are verified.
pub fn is_direct_anthropic_model(model: &AnthropicModel) -> bool {
    model.provider == "anthropic"
        && url::Url::parse(&model.base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .is_some_and(|host| host == DIRECT_API_HOST)
}

/// Safety classifiers on Fable 5, Opus 5 and Sonnet 5.5 can decline benign-adjacent work;
/// Anthropic owns the fallback recommendation.
fn supports_server_side_fallback(model: &AnthropicModel, direct: bool) -> bool {
    let claude = model.claude();
    direct
        && (uses_claude_fable5_messages_contract(claude)
            || resolve_claude_opus5_model_identity(claude).is_some()
            || resolve_claude_sonnet55_model_identity(claude).is_some())
}

/// The system prompt as one cached text block.
pub(crate) fn system_blocks(system_prompt: Option<&str>) -> Option<Value> {
    let system_prompt = system_prompt.filter(|prompt| !prompt.is_empty())?;
    Some(json!([{ "type": "text", "text": system_prompt, "cache_control": cache_control() }]))
}

fn count_cache_control_markers(blocks: Option<&Value>) -> usize {
    blocks
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("cache_control").is_some())
                .count()
        })
        .unwrap_or_default()
}

/// Puts the history breakpoint on the deepest stable user content, and the tools' on the last
/// tool, within Anthropic's four markers.
pub(crate) fn apply_request_cache_control(
    payload: &mut Map<String, Value>,
    cache_breakpoint_opt_outs: &HashSet<usize>,
) {
    if let Some(Value::Array(tools)) = payload.get_mut("tools")
        && let Some(Value::Object(last)) = tools.last_mut()
    {
        last.insert("cache_control".to_string(), cache_control());
    }
    let used = count_cache_control_markers(payload.get("system"))
        + count_cache_control_markers(payload.get("tools"));
    let Some(Value::Array(messages)) = payload.get_mut("messages") else {
        return;
    };
    apply_cache_control_to_messages(
        messages,
        CACHE_CONTROL_LIMIT.saturating_sub(used),
        cache_breakpoint_opt_outs,
    );
}

/// Where the message breakpoint goes: a user text or image block, or a tool result when the
/// history has no such block after it.
fn apply_cache_control_to_messages(
    messages: &mut [Value],
    marker_limit: usize,
    cache_breakpoint_opt_outs: &HashSet<usize>,
) {
    if messages.is_empty() || marker_limit == 0 {
        return;
    }
    // (message, block) of the latest tool result seen while walking back.
    let mut fallback_tool_result: Option<(usize, usize)> = None;
    let mut target: Option<(usize, Option<usize>)> = None;
    'messages: for index in (0..messages.len()).rev() {
        let message = &messages[index];
        if message["role"] != "user" || cache_breakpoint_opt_outs.contains(&index) {
            continue;
        }
        match &message["content"] {
            Value::String(_) => {
                target = Some((index, None));
                break;
            }
            Value::Array(blocks) => {
                for block_index in (0..blocks.len()).rev() {
                    match blocks[block_index]["type"].as_str() {
                        Some("text" | "image") => {
                            target = Some((index, Some(block_index)));
                            break 'messages;
                        }
                        Some("tool_result") if fallback_tool_result.is_none() => {
                            fallback_tool_result = Some((index, block_index));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let mark_fallback = |messages: &mut [Value]| {
        if let Some((index, block_index)) = fallback_tool_result {
            messages[index]["content"][block_index]["cache_control"] = cache_control();
        }
    };
    let Some((index, block_index)) = target else {
        mark_fallback(messages);
        return;
    };
    // With one marker left, the newer tool result keeps it.
    if fallback_tool_result.is_some() && marker_limit == 1 {
        mark_fallback(messages);
        return;
    }
    match block_index {
        Some(block_index) => {
            messages[index]["content"][block_index]["cache_control"] = cache_control();
        }
        None => {
            let text = messages[index]["content"].take();
            messages[index]["content"] =
                json!([{ "type": "text", "text": text, "cache_control": cache_control() }]);
        }
    }
    mark_fallback(messages);
}

/// The `anthropic-beta` header and the payload's betas and fallbacks.
pub(crate) fn apply_request_betas(
    model: &AnthropicModel,
    payload: &mut Map<String, Value>,
) -> Option<String> {
    let claude = model.claude();
    let mut betas = Vec::new();
    // Adaptive-thinking models interleave thinking natively; the beta is deprecated there.
    if !supports_claude_adaptive_thinking(claude) {
        betas.push(INTERLEAVED_THINKING_BETA.to_string());
    }
    let direct = is_direct_anthropic_model(model);
    if supports_server_side_fallback(model, direct) {
        payload.insert("fallbacks".to_string(), json!(SERVER_SIDE_FALLBACKS));
        betas.push(SERVER_SIDE_FALLBACK_BETA.to_string());
    }
    // Binding controls are verified only on direct API-key requests.
    if direct
        && let Some(Value::Object(thinking)) = payload.get_mut("thinking")
        && thinking.get("type") == Some(&json!("adaptive"))
    {
        thinking.insert(
            "block_binding".to_string(),
            json!({ "prefix_mismatch_behavior": "drop_block" }),
        );
        betas.push(THINKING_BINDING_CONTROLS_BETA.to_string());
    }
    let mut seen = BTreeSet::new();
    betas.retain(|beta| seen.insert(beta.clone()));
    (!betas.is_empty()).then(|| betas.join(","))
}

/// Providers whose requests end on a user turn when thinking is on: Anthropic's own and Cloudflare
/// AI Gateway's.
const THINKING_PREFILL_PROVIDERS: &[&str] = &["anthropic", "cloudflare-ai-gateway"];

/// Removes the trailing assistant prefills of a thinking request, keeping an assistant turn that
/// calls tools: extended thinking requires the conversation to end with a user turn.
pub fn strip_thinking_prefill(model: &AnthropicModel, payload: &mut Map<String, Value>) {
    if !THINKING_PREFILL_PROVIDERS.contains(&model.provider.as_str()) {
        return;
    }
    let thinking = payload.get("thinking").and_then(Value::as_object);
    if thinking.is_none_or(|thinking| thinking.get("type") == Some(&json!("disabled"))) {
        return;
    }
    let Some(Value::Array(messages)) = payload.get_mut("messages") else {
        return;
    };
    while let Some(Value::Object(message)) = messages.last() {
        let calls_tools = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
            || message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        matches!(
                            block.get("type").and_then(Value::as_str),
                            Some("tool_use" | "toolCall")
                        )
                    })
                });
        if message.get("role") != Some(&json!("assistant")) || calls_tools {
            break;
        }
        messages.pop();
    }
}

#[cfg(test)]
#[path = "payload_policy_tests.rs"]
mod tests;
