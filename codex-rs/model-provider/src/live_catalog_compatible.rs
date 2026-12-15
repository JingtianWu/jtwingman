//! Conservative projection of an OpenAI-compatible service's live model rows.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use codex_model_provider_info::registry::RegistryModel;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;

use crate::live_catalog::model;

static NON_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[/_:.-])(?:embed(?:ding)?|rerank(?:er)?|whisper|transcri(?:be|ption)|tts|speech|moderation|guard|gpt-image|dall-e|flux|sdxl|stable-diffusion|imagen|image-gen(?:eration)?|text-to-image|veo|sora|video-gen(?:eration)?|text-to-video)(?:$|[/_:.-])").ok()
});
static CHAT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:^|[./:])(?:chat|responses?|generate|completions?)(?:$|[./:])|(?:^|[./:_-])(?:chat[-_]completions?|completions?[-_]chat|text[-_]generation)(?:$|[./:_-])").ok()
});
static REASONING: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[/_:.-])(?:reason(?:er|ing)?|thinking|deepseek-r1|o[134](?:-mini)?|gpt-5)(?:$|[/_:.-])").ok()
});

fn text(row: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        row.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    })
}

fn boolean(row: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| row.get(*key).and_then(Value::as_bool))
}

fn positive(rows: &[&Map<String, Value>], keys: &[&str]) -> Option<i64> {
    rows.iter().find_map(|row| {
        keys.iter().find_map(|key| {
            row.get(*key)
                .and_then(Value::as_i64)
                .filter(|value| *value > 0 && *value <= 9_007_199_254_740_991)
        })
    })
}

fn strings(rows: &[&Map<String, Value>], keys: &[&str]) -> Vec<String> {
    rows.iter()
        .flat_map(|row| keys.iter().filter_map(|key| row.get(*key)?.as_array()))
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(|text| text.trim().to_lowercase())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
        })
        .find(|values| !values.is_empty())
        .unwrap_or_default()
}

fn project_model(row: &Map<String, Value>, fallback: &[RegistryModel]) -> Option<RegistryModel> {
    let id = text(row, &["id", "model", "model_name", "modelName"])?;
    if id.encode_utf16().count() > 512
        || id.chars().any(|c| c <= '\u{20}' || c == '\u{7f}')
        || boolean(row, &["active", "enabled", "available"]) == Some(false)
        || boolean(row, &["archived", "deprecated"]) == Some(true)
    {
        return None;
    }
    let capabilities = row.get("capabilities").and_then(Value::as_object);
    let architecture = row.get("architecture").and_then(Value::as_object);
    let top = row.get("top_provider").and_then(Value::as_object);
    let info = row.get("model_info").and_then(Value::as_object);
    let records: Vec<_> = [Some(row), capabilities, architecture, top, info]
        .into_iter()
        .flatten()
        .collect();
    let chat = capabilities
        .and_then(|caps| {
            boolean(
                caps,
                &["completion_chat", "chat_completion", "chatCompletion"],
            )
        })
        .or_else(|| {
            strings(
                &records,
                &[
                    "capabilities",
                    "features",
                    "endpoints",
                    "supported_endpoints",
                ],
            )
            .iter()
            .any(|value| CHAT.as_ref().is_some_and(|pattern| pattern.is_match(value)))
            .then_some(true)
        });
    let output = strings(
        &records,
        &["output_modalities", "outputModalities", "output"],
    );
    let non_text = (!output.is_empty() && !output.iter().any(|kind| kind == "text"))
        || text(
            row,
            &["type", "task", "model_type", "modelType", "pipeline_tag"],
        )
        .is_some_and(|kind| {
            NON_TEXT
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(&kind))
        });
    if chat == Some(false)
        || (chat != Some(true)
            && (non_text
                || NON_TEXT
                    .as_ref()
                    .is_some_and(|pattern| pattern.is_match(&id))))
    {
        return None;
    }
    let context = positive(
        &records,
        &[
            "context_window",
            "contextWindow",
            "context_length",
            "contextLength",
            "context_size",
            "contextSize",
            "max_context_length",
            "maxModelLen",
            "max_model_len",
            "max_input_tokens",
            "maxInputTokens",
        ],
    );
    if let Some(exact) = fallback.iter().find(|model| model.id == id) {
        let mut entry = exact.clone();
        entry.context_window = entry.context_window.or(context);
        return Some(entry);
    }
    let normalized = id.to_lowercase();
    let mut best_score = 0;
    let mut template = None;
    for entry in fallback {
        let score = normalized
            .chars()
            .zip(entry.id.to_lowercase().chars())
            .take_while(|(left, right)| left == right)
            .count();
        if score > best_score {
            best_score = score;
            template = Some(entry);
        }
    }
    let template = template.filter(|_| best_score >= 4);
    let inputs = strings(
        &[Some(row), architecture, capabilities, info]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        &["input_modalities", "inputModalities", "input"],
    );
    let context = context
        .or(template.and_then(|model| model.context_window))
        .unwrap_or(128_000);
    let max_tokens = positive(
        &[Some(row), top, capabilities, info]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        &[
            "max_completion_tokens",
            "maxCompletionTokens",
            "max_output_tokens",
            "maxOutputTokens",
            "output_token_limit",
            "outputTokenLimit",
            "max_tokens",
            "maxTokens",
        ],
    )
    .or(template.and_then(|model| model.max_tokens))
    .unwrap_or(context.min(8192));
    let features = strings(
        &[Some(row), capabilities, info]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        &["features", "supported_parameters", "supportedParameters"],
    );
    let reasoning = boolean(
        row,
        &[
            "reasoning",
            "supports_reasoning",
            "supportsReasoning",
            "thinking",
        ],
    )
    .unwrap_or_else(|| {
        features
            .iter()
            .any(|feature| feature.contains("reason") || feature.contains("think"))
            || template.is_some_and(|model| model.reasoning)
            || REASONING
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(&id))
    });
    let name = text(row, &["display_name", "displayName", "name"]).unwrap_or_else(|| id.clone());
    let mut entry = model(id, name, template);
    entry.base_url = None;
    entry.reasoning = reasoning;
    if inputs.iter().any(|kind| kind == "image") {
        entry.input = vec!["text".to_string(), "image".to_string()];
    }
    entry.context_window = Some(context);
    entry.max_tokens = Some(max_tokens);
    Some(entry)
}

pub(crate) fn project(
    rows: &[Map<String, Value>],
    fallback: &[RegistryModel],
) -> Vec<RegistryModel> {
    rows.iter()
        .filter_map(|row| project_model(row, fallback))
        .map(|model| (model.id.clone(), model))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect()
}
