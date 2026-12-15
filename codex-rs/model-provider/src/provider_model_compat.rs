//! Request flags some providers' models need that their registry entries do not carry.

use codex_chat_completions::model::CompletionsModel;
use codex_model_provider_info::registry::registry_provider;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// Tool-schema keywords xAI-backed and Volcengine models reject.
const LENGTH_AND_COUNT_KEYWORDS: [&str; 6] = [
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minContains",
    "maxContains",
];

/// `flags` under the model's own flags.
fn defaults_under(model: &mut CompletionsModel, flags: Value) {
    let Value::Object(mut merged) = flags else {
        return;
    };
    merged.extend(std::mem::take(&mut model.compat));
    model.compat = merged;
}

/// `flags` over the model's own flags.
fn patch(model: &mut CompletionsModel, flags: Value) {
    if let Value::Object(flags) = flags {
        model.compat.extend(flags);
    }
}

fn set_default(model: &mut CompletionsModel, key: &str, value: Value) {
    model.compat.entry(key.to_string()).or_insert(value);
}

/// Mistral's reasoning models map every level to `none` or `high`.
fn mistral_effort_map(model_id: &str) -> Option<Map<String, Value>> {
    matches!(
        model_id,
        "mistral-small-latest" | "mistral-small-2603" | "mistral-medium-3-5"
    )
    .then(|| {
        [
            ("off", "none"),
            ("minimal", "none"),
            ("low", "high"),
            ("medium", "high"),
            ("high", "high"),
            ("xhigh", "high"),
            ("adaptive", "high"),
            ("max", "high"),
        ]
        .into_iter()
        .map(|(level, effort)| (level.to_string(), json!(effort)))
        .collect()
    })
}

/// Featherless's flags for any model: its default model's, with OpenAI's reasoning format.
fn featherless_flags() -> Value {
    let mut flags = registry_provider("featherless")
        .and_then(|provider| {
            provider
                .models
                .iter()
                .find(|model| model.id == "Qwen/Qwen3-32B")
        })
        .map(|model| model.compat.clone())
        .unwrap_or_default();
    flags.insert("thinkingFormat".to_string(), json!("openai"));
    Value::Object(flags)
}

/// Applies the provider's code-set flags to `model`.
pub(crate) fn apply_provider_model_compat(model: &mut CompletionsModel) {
    match model.provider.as_str() {
        "baseten" => defaults_under(
            model,
            json!({
                "supportsStore": false,
                "supportsDeveloperRole": false,
                "supportsUsageInStreaming": true,
                "supportsStrictMode": true,
                "supportsTools": true,
                "maxTokensField": "max_tokens",
            }),
        ),
        "chutes" => patch(model, json!({ "supportsUsageInStreaming": false })),
        "deepinfra" => {
            set_default(model, "supportsUsageInStreaming", json!(true));
            // DeepSeek's models emit DSML and reasoning that only DeepSeek's format reads.
            let vendor = model.id.to_lowercase();
            if vendor.split('/').next() == Some("deepseek-ai") {
                set_default(model, "thinkingFormat", json!("deepseek"));
            }
        }
        "featherless" => defaults_under(model, featherless_flags()),
        "mistral" => {
            let effort_map = mistral_effort_map(&model.id);
            patch(
                model,
                json!({
                    "supportsStore": false,
                    "supportsPromptCacheKey": true,
                    "supportsLongCacheRetention": false,
                    "maxTokensField": "max_tokens",
                    "supportsReasoningEffort": effort_map.is_some(),
                }),
            );
            match effort_map {
                Some(map) => {
                    model
                        .compat
                        .insert("reasoningEffortMap".to_string(), Value::Object(map));
                }
                None => {
                    model.compat.remove("reasoningEffortMap");
                }
            }
        }
        "opencode-go"
            if matches!(
                model.id.trim().to_lowercase().as_str(),
                "kimi-k2.5" | "kimi-k2.6" | "kimi-k2.7-code"
            ) && (model.reasoning
                || model.compat.get("supportsReasoningEffort") == Some(&Value::Bool(true))) =>
        {
            // Go's Kimi K2 models take no reasoning.
            model.reasoning = false;
            patch(model, json!({ "supportsReasoningEffort": false }));
        }
        "venice" => {
            set_default(model, "supportsUsageInStreaming", json!(false));
            if model.id.to_lowercase().contains("grok") {
                patch(
                    model,
                    json!({
                        "toolSchemaProfile": "xai",
                        "unsupportedToolSchemaKeywords": LENGTH_AND_COUNT_KEYWORDS,
                        "toolCallArgumentsEncoding": "html-entities",
                    }),
                );
            }
        }
        "volcengine" | "volcengine-plan" => {
            let existing = match model.compat.get("unsupportedToolSchemaKeywords") {
                Some(Value::Array(existing)) => existing.clone(),
                _ => Vec::new(),
            };
            let mut keywords: Vec<Value> = Vec::new();
            for keyword in existing
                .into_iter()
                .chain(LENGTH_AND_COUNT_KEYWORDS.map(|keyword| json!(keyword)))
            {
                if !keywords.contains(&keyword) {
                    keywords.push(keyword);
                }
            }
            model.compat.insert(
                "unsupportedToolSchemaKeywords".to_string(),
                Value::Array(keywords),
            );
        }
        "xiaomi" | "xiaomi-token-plan" => patch(model, json!({ "omitEmptyArrayItems": true })),
        _ => {}
    }
}

#[cfg(test)]
#[path = "provider_model_compat_tests.rs"]
mod tests;
