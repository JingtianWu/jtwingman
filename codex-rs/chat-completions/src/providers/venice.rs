//! Venice's request adjustments: DeepSeek V4 replays its reasoning, and Gemini's tool history keeps
//! its thought signatures or, for Gemini 3 without them, is replayed as text.

use std::collections::HashMap;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::shared::ReplayOptions;
use super::shared::normalize_reasoning_replay;
use crate::model::CompletionsModel;
use crate::model::OPENAI_COMPLETIONS_API;

/// A tool call of an earlier assistant turn, with the signature it may be replayed with.
struct HistoricalCall {
    id: String,
    name: String,
    signature: Option<String>,
}

fn historical_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
    }
}

/// A historical call's id, name and its text form.
fn describe_call(call: &Value) -> (Option<String>, String, String) {
    let function = call.get("function");
    let name = function
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown_tool")
        .to_string();
    let mut arguments = historical_value(function.and_then(|function| function.get("arguments")));
    if arguments.is_empty() {
        arguments = "{}".to_string();
    }
    let id = call.get("id").and_then(Value::as_str).map(str::to_string);
    let text = format!("[Historical tool call: {name}({arguments})]");
    (id, name, text)
}

fn historical_batches(
    context: &Context,
    model: &CompletionsModel,
) -> (Vec<Vec<HistoricalCall>>, bool) {
    let mut batches = Vec::new();
    let mut has_signature = false;
    for message in &context.messages {
        let Message::Assistant(message) = message else {
            continue;
        };
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            continue;
        }
        let exact_route = message.api == OPENAI_COMPLETIONS_API
            && message.provider == model.provider
            && message.model == model.id;
        let batch: Vec<HistoricalCall> = message
            .content
            .iter()
            .filter_map(|block| match block {
                AssistantBlock::ToolCall(call) => Some(call),
                _ => None,
            })
            .map(|call| {
                let signature = call
                    .thought_signature
                    .clone()
                    .filter(|signature| exact_route && !signature.is_empty());
                has_signature |= signature.is_some();
                HistoricalCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    signature,
                }
            })
            .collect();
        if !batch.is_empty() {
            batches.push(batch);
        }
    }
    (batches, has_signature)
}

/// Gemini's tool history with its thought signatures, or as text where Gemini 3 lacks them.
fn gemini_tool_history(
    params: &mut Map<String, Value>,
    context: &Context,
    model: &CompletionsModel,
) {
    let id = model.id.trim().to_lowercase();
    if !id.starts_with("gemini-") {
        return;
    }
    let gemini_3 = id
        .strip_prefix("gemini-3")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('-'));
    let (batches, has_signature) = historical_batches(context, model);
    if !has_signature && !gemini_3 {
        return;
    }
    let Some(Value::Array(messages)) = params.get_mut("messages") else {
        return;
    };
    let mut batch_index = 0;
    // Results of a batch replayed as text become text too, matched to that batch's calls.
    let mut pending: Option<HashMap<String, Vec<String>>> = None;
    for message in messages.iter_mut() {
        let Value::Object(record) = message else {
            pending = None;
            continue;
        };
        if record.get("role").and_then(Value::as_str) == Some("tool") {
            let Some(call_id) = record
                .get("tool_call_id")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            let Some(calls) = pending.as_mut() else {
                continue;
            };
            let Some(names) = calls.get_mut(&call_id) else {
                continue;
            };
            if names.is_empty() {
                continue;
            }
            let name = names.remove(0);
            if names.is_empty() {
                calls.remove(&call_id);
            }
            let result = historical_value(record.get("content"));
            record.clear();
            record.insert("role".to_string(), json!("user"));
            record.insert(
                "content".to_string(),
                json!(format!("[Historical tool result for {name}:\n{result}]")),
            );
            continue;
        }
        pending = None;
        if record.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(Value::Array(calls)) = record.get_mut("tool_calls") else {
            continue;
        };
        // Call ids can repeat across turns; match signatures to this turn's batch.
        let batch = batches.get(batch_index);
        batch_index += 1;
        let mut downgrade = false;
        let mut described = Vec::new();
        for (index, call) in calls.iter_mut().enumerate() {
            let Value::Object(call_record) = call else {
                continue;
            };
            let (call_id, name, text) = describe_call(&Value::Object(call_record.clone()));
            let signature = batch
                .and_then(|batch| batch.get(index))
                .filter(|historical| {
                    call_id.as_deref() == Some(historical.id.as_str()) && historical.name == name
                })
                .and_then(|historical| historical.signature.clone());
            match signature {
                Some(signature) => {
                    call_record.insert("thought_signature".to_string(), json!(signature));
                }
                None if gemini_3 => downgrade = true,
                None => {}
            }
            described.push((call_id, name, text));
        }
        if !downgrade {
            continue;
        }
        let mut downgraded: HashMap<String, Vec<String>> = HashMap::new();
        for (call_id, name, _) in &described {
            if let Some(call_id) = call_id {
                downgraded
                    .entry(call_id.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
        pending = Some(downgraded);
        let content = std::iter::once(historical_value(record.get("content")))
            .chain(described.into_iter().map(|(_, _, text)| text))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        record.insert("content".to_string(), json!(content));
        record.remove("tool_calls");
    }
}

pub(super) fn patch(params: &mut Map<String, Value>, model: &CompletionsModel, context: &Context) {
    if matches!(model.id.as_str(), "deepseek-v4-flash" | "deepseek-v4-pro") {
        for field in ["thinking", "reasoning", "reasoning_effort"] {
            params.remove(field);
        }
        normalize_reasoning_replay(
            params,
            &ReplayOptions {
                thinking_enabled: true,
                replace_null_reasoning_content: true,
                ..ReplayOptions::default()
            },
        );
    }
    gemini_tool_history(params, context, model);
}
