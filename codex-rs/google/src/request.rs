//! The `streamGenerateContent` request body: generation config with thinking, the conversation as
//! contents, the system instruction and the tools as function declarations.

use std::collections::BTreeMap;

use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::ModelRef;
use codex_protocol::conversation::TransformHooks;
use codex_protocol::conversation::transform_messages;
use codex_protocol::openai_models::InputModality;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::messages::project_messages;
use crate::model::GoogleModel;
use crate::model::requires_tool_call_id;
use crate::model::requires_tool_call_signature;
use crate::model::strip_provider_prefix;
use crate::schema::clean_schema_for_gemini;
use crate::thinking::ThinkingConfig;
use crate::thinking::sanitize_payload;
use crate::thinking::thinking_config;

/// Which functions the model may call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    /// Require a call to any of the declared functions.
    Any,
    Function(String),
}

/// What a request asks for beyond the conversation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestOptions {
    /// The turn's thinking level: `off`, `minimal`, `low`, `medium`, `high`, `adaptive`, ...
    pub thinking_level: Option<String>,
    /// Explicit provider thinking controls.
    pub thinking: Option<ThinkingConfig>,
    /// Budget overrides keyed by `minimal`, `low`, `medium`, or `high`.
    pub thinking_budgets: BTreeMap<String, i64>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub stop: Vec<String>,
    pub tool_choice: Option<ToolChoice>,
    /// A provider cache containing the system instruction and tool declarations.
    pub cached_content: Option<String>,
    /// Rewrite tool schemas into Gemini's subset, as the Google provider does.
    pub clean_tool_schemas: bool,
}

/// A foreign tool-call id in the characters and length Gemini takes.
fn normalize_tool_call_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

fn model_ref(model: &GoogleModel) -> ModelRef {
    ModelRef {
        provider: model.provider.clone(),
        api: model.api.clone(),
        id: model.id.clone(),
        input: model
            .input
            .iter()
            .filter_map(|kind| match kind.as_str() {
                "text" => Some(InputModality::Text),
                "image" => Some(InputModality::Image),
                _ => None,
            })
            .collect(),
    }
}

/// The request body.
pub fn build_request(
    model: &GoogleModel,
    context: &Context,
    options: &RequestOptions,
) -> Result<Map<String, Value>, String> {
    let mut generation = Map::new();
    if let Some(temperature) = options.temperature {
        generation.insert("temperature".to_string(), json!(temperature));
    }
    if let Some(max_tokens) = options.max_tokens {
        generation.insert("maxOutputTokens".to_string(), json!(max_tokens));
    }
    if !options.stop.is_empty() {
        generation.insert("stopSequences".to_string(), json!(options.stop));
    }
    if let Some(config) = thinking_config(model, options)? {
        generation.insert("thinkingConfig".to_string(), Value::Object(config));
    }

    let normalize = |id: &str, _: &ModelRef, _: &AssistantMessage| {
        if requires_tool_call_id(&model.id) {
            normalize_tool_call_id(id)
        } else {
            id.to_string()
        }
    };
    let messages = transform_messages(
        &context.messages,
        &model_ref(model),
        &TransformHooks {
            thinking_replay_mode: None,
            normalize_tool_call_id: Some(&normalize),
        },
    );
    let mut request = Map::new();
    let cached_content = options
        .cached_content
        .as_deref()
        .map(str::trim)
        .filter(|cache| !cache.is_empty());
    if let Some(cached_content) = cached_content {
        request.insert("cachedContent".to_string(), json!(cached_content));
    }
    request.insert(
        "contents".to_string(),
        Value::Array(project_messages(
            model,
            &messages,
            requires_tool_call_signature(&model.id),
        )),
    );
    if !generation.is_empty() {
        request.insert("generationConfig".to_string(), Value::Object(generation));
    }
    if let Some(system_prompt) = context
        .system_prompt
        .as_deref()
        .filter(|prompt| !prompt.is_empty())
        .filter(|_| cached_content.is_none())
    {
        request.insert(
            "systemInstruction".to_string(),
            json!({ "parts": [{ "text": system_prompt }] }),
        );
    }
    if let Some(tools) = context
        .tools
        .as_deref()
        .filter(|tools| !tools.is_empty())
        .filter(|_| cached_content.is_none())
    {
        let mut tools: Vec<_> = tools.iter().collect();
        // Sorted, so discovery order does not change otherwise identical requests.
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        let declarations: Vec<Value> = tools
            .iter()
            .map(|tool| {
                let parameters = if options.clean_tool_schemas {
                    clean_schema_for_gemini(&tool.parameters)
                } else {
                    tool.parameters.clone()
                };
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parametersJsonSchema": parameters,
                })
            })
            .collect();
        request.insert(
            "tools".to_string(),
            json!([{ "functionDeclarations": declarations }]),
        );
        if let Some(choice) = &options.tool_choice {
            let config = match choice {
                ToolChoice::Auto => json!({ "mode": "AUTO" }),
                ToolChoice::None => json!({ "mode": "NONE" }),
                ToolChoice::Any => json!({ "mode": "ANY" }),
                ToolChoice::Function(name) => {
                    json!({ "mode": "ANY", "allowedFunctionNames": [name] })
                }
            };
            request.insert(
                "toolConfig".to_string(),
                json!({ "functionCallingConfig": config }),
            );
        }
    }
    // The Google provider's thinking wrapper, on the request about to leave.
    let model_id = strip_provider_prefix(&model.id);
    let model_id = model_id.strip_prefix("models/").unwrap_or(model_id);
    sanitize_payload(&mut request, model_id, options.thinking_level.as_deref());
    Ok(request)
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
