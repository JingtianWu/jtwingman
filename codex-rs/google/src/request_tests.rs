use codex_protocol::conversation::Message;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;

use super::*;

fn model(id: &str) -> GoogleModel {
    GoogleModel {
        provider: "google".to_string(),
        id: id.to_string(),
        api: "google-generative-ai".to_string(),
        base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
        reasoning: true,
        input: vec!["text".to_string()],
    }
}

#[test]
fn the_request_carries_config_contents_instruction_and_sorted_tools() {
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![Message::User(UserMessage {
            content: UserContent::Text("hi".to_string()),
            timestamp: 0,
            runtime_context_carrier: None,
            runtime_context_carrier_retained: None,
        })],
        tools: Some(vec![
            Tool {
                name: "write".to_string(),
                description: "Write".to_string(),
                parameters: json!({ "type": "object", "additionalProperties": false }),
            },
            Tool {
                name: "read".to_string(),
                description: "Read".to_string(),
                parameters: json!({ "type": "object" }),
            },
        ]),
    };
    let request = build_request(
        &model("gemini-3-flash"),
        &context,
        &RequestOptions {
            thinking_level: Some("low".to_string()),
            max_tokens: Some(8192),
            clean_tool_schemas: true,
            ..RequestOptions::default()
        },
    )
    .expect("builds");
    assert_eq!(
        Value::Object(request),
        json!({
            "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
            "generationConfig": {
                "maxOutputTokens": 8192,
                "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "LOW" },
            },
            "systemInstruction": { "parts": [{ "text": "Be brief." }] },
            "tools": [{ "functionDeclarations": [
                { "name": "read", "description": "Read", "parametersJsonSchema": { "type": "object" } },
                { "name": "write", "description": "Write", "parametersJsonSchema": { "type": "object" } },
            ] }],
        })
    );
}

#[test]
fn foreign_tool_call_ids_fit_geminis_for_claude_models() {
    assert_eq!(normalize_tool_call_id("call:1/x"), "call_1_x");
    assert_eq!(normalize_tool_call_id(&"a".repeat(80)).len(), 64);
}

#[test]
fn request_controls_and_cached_content_follow_the_provider_contract() {
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: Vec::new(),
        tools: Some(vec![Tool {
            name: "read".to_string(),
            description: "Read".to_string(),
            parameters: json!({ "type": "object" }),
        }]),
    };
    for (choice, expected_choice) in [
        (ToolChoice::Auto, json!({ "mode": "AUTO" })),
        (ToolChoice::None, json!({ "mode": "NONE" })),
        (ToolChoice::Any, json!({ "mode": "ANY" })),
        (
            ToolChoice::Function("read".to_string()),
            json!({ "mode": "ANY", "allowedFunctionNames": ["read"] }),
        ),
    ] {
        for cache in [None, Some(" \n"), Some(" cachedContents/request-cache ")] {
            let request = build_request(
                &model("gemini-3-flash"),
                &context,
                &RequestOptions {
                    temperature: Some(0.0),
                    stop: vec!["</tool>".to_string(), "\n\nObservation:".to_string()],
                    max_tokens: Some(128),
                    tool_choice: Some(choice.clone()),
                    cached_content: cache.map(str::to_string),
                    ..RequestOptions::default()
                },
            )
            .expect("builds");
            let mut expected = json!({
                "contents": [{ "role": "user", "parts": [{ "text": " " }] }],
                "generationConfig": {
                    "temperature": 0.0,
                    "stopSequences": ["</tool>", "\n\nObservation:"],
                    "maxOutputTokens": 128,
                    "thinkingConfig": { "thinkingLevel": "MINIMAL" },
                },
            });
            if cache == Some(" cachedContents/request-cache ") {
                expected["cachedContent"] = json!("cachedContents/request-cache");
            } else {
                expected["systemInstruction"] = json!({ "parts": [{ "text": "Be brief." }] });
                expected["tools"] = json!([{ "functionDeclarations": [{
                    "name": "read", "description": "Read", "parametersJsonSchema": { "type": "object" },
                }] }]);
                expected["toolConfig"] = json!({ "functionCallingConfig": expected_choice });
            }
            assert_eq!(Value::Object(request), expected);
        }
    }
    let no_tools = Context {
        tools: None,
        ..context
    };
    let mut non_reasoning_model = model("gemini-2.0-flash");
    non_reasoning_model.reasoning = false;
    let request = build_request(
        &non_reasoning_model,
        &no_tools,
        &RequestOptions {
            tool_choice: Some(ToolChoice::Any),
            ..RequestOptions::default()
        },
    )
    .expect("builds");
    assert_eq!(
        Value::Object(request),
        json!({
            "contents": [{ "role": "user", "parts": [{ "text": " " }] }],
            "systemInstruction": { "parts": [{ "text": "Be brief." }] },
        })
    );
}

#[test]
fn explicit_thinking_and_custom_budgets_reach_the_request() {
    use crate::thinking::ThinkingConfig;
    use crate::thinking::ThinkingLevel;

    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    let budget = || {
        Some(ThinkingConfig::Enabled {
            level: None,
            budget_tokens: Some(8192),
        })
    };
    for (id, thinking, expected) in [
        (
            "gemini-3-flash",
            budget(),
            json!({ "includeThoughts": true, "thinkingLevel": "MEDIUM" }),
        ),
        (
            "gemini-3-pro",
            budget(),
            json!({ "includeThoughts": true, "thinkingLevel": "HIGH" }),
        ),
        (
            "gemini-2.5-flash",
            budget(),
            json!({ "includeThoughts": true, "thinkingBudget": 8192 }),
        ),
        (
            "gemini-2.5-pro",
            Some(ThinkingConfig::Enabled {
                level: None,
                budget_tokens: Some(0),
            }),
            json!({ "includeThoughts": true }),
        ),
        (
            "gemini-3.7-flash",
            Some(ThinkingConfig::Enabled {
                level: Some(ThinkingLevel::Minimal),
                budget_tokens: Some(8192),
            }),
            json!({ "includeThoughts": true, "thinkingLevel": "LOW" }),
        ),
        (
            "gemini-3-pro",
            Some(ThinkingConfig::Enabled {
                level: Some(ThinkingLevel::Medium),
                budget_tokens: None,
            }),
            json!({ "includeThoughts": true, "thinkingLevel": "HIGH" }),
        ),
        (
            "gemini-2.5-flash",
            Some(ThinkingConfig::Disabled),
            json!({ "thinkingBudget": 0 }),
        ),
        (
            "gemini-3-flash",
            Some(ThinkingConfig::Enabled {
                level: None,
                budget_tokens: None,
            }),
            json!({ "includeThoughts": true }),
        ),
    ] {
        let request = build_request(
            &model(id),
            &context,
            &RequestOptions {
                thinking,
                ..RequestOptions::default()
            },
        )
        .expect("builds");
        assert_eq!(
            request["generationConfig"],
            json!({ "thinkingConfig": expected }),
            "{id}"
        );
    }
    for level in ["high", "max", "xhigh"] {
        let request = build_request(
            &model("gemini-2.5-flash"),
            &context,
            &RequestOptions {
                thinking_level: Some(level.to_string()),
                thinking_budgets: BTreeMap::from_iter([("high".to_string(), 4096)]),
                ..RequestOptions::default()
            },
        )
        .expect("builds");
        assert_eq!(
            request["generationConfig"],
            json!({
                "thinkingConfig": { "includeThoughts": true, "thinkingBudget": 4096 },
            })
        );
    }
    for (thinking, expected) in [
        (ThinkingConfig::Disabled, json!({ "thinkingBudget": 0 })),
        (
            ThinkingConfig::Enabled {
                level: None,
                budget_tokens: Some(8192),
            },
            json!({ "includeThoughts": true, "thinkingBudget": 8192 }),
        ),
    ] {
        let options = RequestOptions {
            thinking: Some(thinking),
            thinking_level: Some("high".to_string()),
            thinking_budgets: BTreeMap::from_iter([("high".to_string(), 4096)]),
            ..RequestOptions::default()
        };
        let request =
            build_request(&model("gemini-2.5-flash"), &context, &options).expect("builds");
        assert_eq!(
            request["generationConfig"],
            json!({ "thinkingConfig": expected })
        );
        let mut non_reasoning_model = model("gemini-2.5-flash");
        non_reasoning_model.reasoning = false;
        let request = build_request(&non_reasoning_model, &context, &options).expect("builds");
        assert_eq!(
            Value::Object(request),
            json!({
                "contents": [{ "role": "user", "parts": [{ "text": " " }] }],
            })
        );
    }
}
