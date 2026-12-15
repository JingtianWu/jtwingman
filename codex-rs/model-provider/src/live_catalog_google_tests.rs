use codex_model_provider_info::registry::registry_provider;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn text_models_that_generate_content_are_listed_with_their_limits() {
    let fallback = registry_provider("google").expect("google").models.clone();
    let rows: Vec<Map<String, Value>> = [
        json!({ "name": "models/gemini-2.5-flash-preview-09-25", "displayName": "Gemini 2.5 Flash Preview",
                "supportedGenerationMethods": ["generateContent"], "inputTokenLimit": 1048576,
                "outputTokenLimit": 65536, "thinking": true }),
        json!({ "name": "models/gemma-3-1b-it", "supportedGenerationMethods": ["generateContent"],
                "inputTokenLimit": 32768, "outputTokenLimit": 8192 }),
        json!({ "name": "models/gemini-2.5-flash-image", "supportedGenerationMethods": ["generateContent"],
                "inputTokenLimit": 32768, "outputTokenLimit": 8192 }),
        json!({ "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"],
                "inputTokenLimit": 2048, "outputTokenLimit": 1 }),
        json!({ "name": "models/gemini-3-flash-preview", "supportedGenerationMethods": ["countTokens"],
                "inputTokenLimit": 1, "outputTokenLimit": 1 }),
    ]
    .iter()
    .filter_map(|row| row.as_object().cloned())
    .collect();
    let models = project(&rows, &fallback);
    assert_eq!(
        models
            .iter()
            .map(|model| (
                model.id.as_str(),
                model.name.as_str(),
                model.reasoning,
                model.input.len(),
                model.context_window
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "gemini-2.5-flash-preview-09-25",
                "Gemini 2.5 Flash Preview",
                true,
                2,
                Some(1048576)
            ),
            ("gemma-3-1b-it", "gemma-3-1b-it", false, 1, Some(32768)),
        ]
    );
}
