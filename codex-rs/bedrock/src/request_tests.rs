use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;

use super::*;
use crate::model::tests::model;

fn user(text: &str, carrier: bool) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 1,
        runtime_context_carrier: carrier.then_some(true),
        runtime_context_carrier_retained: None,
    })
}

fn assistant(model: &BedrockModel, content: Vec<AssistantBlock>) -> Message {
    Message::Assistant(AssistantMessage {
        content,
        api: model.api.clone(),
        provider: model.provider.clone(),
        model: model.id.clone(),
        response_model: None,
        response_id: None,
        provider_replay: None,
        turn_id: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::ToolUse,
        end_turn: None,
        error_message: None,
        error_code: None,
        error_type: None,
        error_body: None,
        timestamp: 2,
    })
}

fn call(id: &str) -> AssistantBlock {
    AssistantBlock::ToolCall(ToolCall {
        is_async: false,
        id: id.to_string(),
        name: "read".to_string(),
        arguments: json!({ "path": "a" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        thought_signature: None,
        execution_mode: None,
    })
}

fn result(id: &str, content: Vec<InputBlock>) -> Message {
    Message::ToolResult(ToolResultMessage {
        tool_call_id: id.to_string(),
        tool_name: "read".to_string(),
        content,
        details: None,
        is_error: false,
        timestamp: 3,
    })
}

const PNG: &str = "iVBORw0KGgo=";

fn image() -> InputBlock {
    InputBlock::Image(ImageContent {
        data: PNG.to_string(),
        mime_type: "image/png".to_string(),
    })
}

fn text(text: &str) -> InputBlock {
    InputBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

#[test]
fn a_turn_becomes_converse_messages_with_cache_checkpoints() {
    let claude = model("us.anthropic.claude-sonnet-4-6", "");
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![
            user("read a and b", false),
            assistant(
                &claude,
                vec![
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "plan".to_string(),
                        thinking_signature: Some("sig".to_string()),
                        redacted: None,
                    }),
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "[Reasoning redacted]".to_string(),
                        thinking_signature: Some("b3BhcXVl".to_string()),
                        redacted: Some(true),
                    }),
                    AssistantBlock::Text(TextContent {
                        text: "  ".to_string(),
                        text_signature: None,
                    }),
                    call("call.1"),
                    call("call_2"),
                ],
            ),
            result("call.1", vec![text("A")]),
            result("call_2", Vec::new()),
            user("runtime context", true),
        ],
        tools: Some(vec![Tool {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({ "type": "object" }),
        }]),
    };
    let body = build_request(
        &claude,
        &context,
        &ConverseOptions {
            max_tokens: Some(1_000),
            temperature: Some(0.5),
            ..ConverseOptions::default()
        },
        CacheRetention::Long,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        Value::Object(body),
        json!({
            "messages": [
                { "role": "user", "content": [{ "text": "read a and b" }] },
                { "role": "assistant", "content": [
                    { "reasoningContent": { "reasoningText": { "text": "plan", "signature": "sig" } } },
                    { "reasoningContent": { "redactedContent": "b3BhcXVl" } },
                    { "toolUse": { "toolUseId": "call.1", "name": "read", "input": { "path": "a" } } },
                    { "toolUse": { "toolUseId": "call_2", "name": "read", "input": { "path": "a" } } },
                ] },
                // The same model's ids are kept; the turn's results go in one message, the
                // checkpoint before the runtime context.
                { "role": "user", "content": [
                    { "toolResult": { "toolUseId": "call.1", "content": [{ "text": "A" }], "status": "success" } },
                    { "toolResult": { "toolUseId": "call_2", "content": [{ "text": "(no output)" }], "status": "success" } },
                    { "cachePoint": { "type": "default", "ttl": "1h" } },
                ] },
                { "role": "user", "content": [{ "text": "runtime context" }] },
            ],
            "system": [{ "text": "Be brief." }, { "cachePoint": { "type": "default", "ttl": "1h" } }],
            "inferenceConfig": { "maxTokens": 1_000, "temperature": 0.5 },
            "toolConfig": { "tools": [{ "toolSpec": {
                "name": "read", "description": "Read a file", "inputSchema": { "json": { "type": "object" } },
            } }] },
        })
    );
}

#[test]
fn other_models_get_reasoning_as_text_and_no_cache_points() {
    let llama = model("meta.llama4-maverick-17b-instruct-v1:0", "Llama 4 Maverick");
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("hi", false),
            assistant(
                &llama,
                vec![
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "plan".to_string(),
                        thinking_signature: Some("sig".to_string()),
                        redacted: None,
                    }),
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "[Reasoning redacted]".to_string(),
                        thinking_signature: Some("b3BhcXVl".to_string()),
                        redacted: Some(true),
                    }),
                ],
            ),
            user("again", false),
        ],
        tools: None,
    };
    let body = build_request(
        &llama,
        &context,
        &ConverseOptions::default(),
        CacheRetention::Short,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        body["messages"],
        json!([
            { "role": "user", "content": [{ "text": "hi" }] },
            { "role": "assistant", "content": [{ "text": "plan" }] },
            { "role": "user", "content": [{ "text": "again" }] },
        ])
    );
    assert!(body.get("system").is_none() && body.get("toolConfig").is_none());
}

#[test]
fn gpt_56_sol_takes_tool_result_images_after_the_results() {
    let sol = model("openai.gpt-5.6-sol", "GPT-5.6 Sol");
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("look", false),
            assistant(&sol, vec![call("c1")]),
            result("c1", vec![text("shot"), image()]),
        ],
        tools: None,
    };
    let body = build_request(
        &sol,
        &context,
        &ConverseOptions::default(),
        CacheRetention::Short,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        body["messages"][2]["content"],
        json!([
            { "toolResult": { "toolUseId": "c1", "status": "success", "content": [
                { "text": "shot" },
                { "text": "(see attached images labeled \"Images from tool result c1\")" },
            ] } },
            { "text": "Images from tool result c1:" },
            { "image": { "format": "png", "source": { "bytes": PNG } } },
        ])
    );
}

#[test]
fn claude_5_asks_for_its_stop_details_and_adaptive_thinking_drops_temperature() {
    let opus = model("global.anthropic.claude-opus-5", "");
    let context = Context {
        system_prompt: None,
        messages: vec![user("hi", false)],
        tools: None,
    };
    let options = crate::thinking::resolve_options(&opus, Some("high"), None, Default::default());
    let body = build_request(
        &opus,
        &context,
        &ConverseOptions {
            temperature: Some(1.0),
            ..options
        },
        CacheRetention::Short,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        body["additionalModelResponseFieldPaths"],
        json!(["/stop_details"])
    );
    assert_eq!(body["inferenceConfig"], json!({ "maxTokens": 64_000 }));
    assert_eq!(
        body["additionalModelRequestFields"]["output_config"],
        json!({ "effort": "high" })
    );
    // A malformed image is refused before the request leaves.
    let broken = Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage {
            content: UserContent::Blocks(vec![InputBlock::Image(ImageContent {
                data: "%%%".to_string(),
                mime_type: "image/png".to_string(),
            })]),
            timestamp: 1,
            runtime_context_carrier: None,
            runtime_context_carrier_retained: None,
        })],
        tools: None,
    };
    assert_eq!(
        build_request(
            &opus,
            &broken,
            &ConverseOptions::default(),
            CacheRetention::Short
        )
        .err(),
        Some("Amazon Bedrock image content has malformed base64".to_string())
    );
}

#[test]
fn nova_caches_only_when_asked() {
    let nova = model("us.amazon.nova-pro-v1:0", "Nova Pro");
    assert_eq!(cache_retention(&nova, None), CacheRetention::None);
    assert_eq!(
        cache_retention(&nova, Some(CacheRetention::Short)),
        CacheRetention::Short
    );
    let context = Context {
        system_prompt: Some("s".to_string()),
        messages: vec![user("hi", false)],
        tools: None,
    };
    let body = build_request(
        &nova,
        &context,
        &ConverseOptions::default(),
        CacheRetention::Short,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        body["system"],
        json!([{ "text": "s" }, { "cachePoint": { "type": "default" } }])
    );
}

#[test]
fn image_and_redacted_reasoning_base64_follow_the_reference_dialect() {
    let claude = model("us.anthropic.claude-sonnet-4-6", "");
    for data in ["aGk=", "aGk", " aG\nk\t", "a\0Gk"] {
        let context = Context {
            system_prompt: None,
            messages: vec![
                Message::User(UserMessage {
                    content: UserContent::Blocks(vec![InputBlock::Image(ImageContent {
                        data: data.to_string(),
                        mime_type: "image/png".to_string(),
                    })]),
                    timestamp: 1,
                    runtime_context_carrier: None,
                    runtime_context_carrier_retained: None,
                }),
                assistant(
                    &claude,
                    vec![AssistantBlock::Thinking(ThinkingContent {
                        thinking: "[Reasoning redacted]".to_string(),
                        thinking_signature: Some(data.to_string()),
                        redacted: Some(true),
                    })],
                ),
                user("continue", false),
            ],
            tools: None,
        };
        let body = build_request(
            &claude,
            &context,
            &ConverseOptions::default(),
            CacheRetention::None,
        )
        .expect("valid padded or unpadded base64");
        assert_eq!(
            body["messages"][0]["content"][0]["image"]["source"]["bytes"],
            json!("aGk=")
        );
        assert_eq!(
            body["messages"][1]["content"][0]["reasoningContent"]["redactedContent"],
            json!("aGk=")
        );
    }
    for data in ["", " \n", "a", "aGk==", "aG==", "aGl=", "aGk\u{a0}"] {
        assert!(image_block("image/png", data).is_err(), "{data:?}");
        let Message::Assistant(message) = assistant(
            &claude,
            vec![AssistantBlock::Thinking(ThinkingContent {
                thinking: "[Reasoning redacted]".to_string(),
                thinking_signature: Some(data.to_string()),
                redacted: Some(true),
            })],
        ) else {
            unreachable!()
        };
        assert!(assistant_content(&claude, &message).is_err(), "{data:?}");
    }
}

#[test]
fn tool_choices_preserve_disabling_and_normalize_for_adaptive_thinking() {
    let context = Context {
        system_prompt: None,
        messages: vec![user("look up a", false)],
        tools: Some(vec![Tool {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({ "type": "object" }),
        }]),
    };
    let choices = [
        (None, None),
        (Some(ToolChoice::Auto), Some(json!({ "auto": {} }))),
        (Some(ToolChoice::Any), Some(json!({ "any": {} }))),
        (
            Some(ToolChoice::Tool {
                name: "read".to_string(),
            }),
            Some(json!({ "tool": { "name": "read" } })),
        ),
        (Some(ToolChoice::None), None),
    ];
    for (id, reasoning, adaptive) in [
        ("amazon.nova-pro-v1:0", None, false),
        ("anthropic.claude-sonnet-4-6", Some("off"), false),
        ("anthropic.claude-sonnet-4-6", Some("high"), true),
        ("anthropic.claude-fable-5", Some("off"), true),
    ] {
        let model = model(id, "");
        for (choice, expected) in &choices {
            let options = ConverseOptions {
                reasoning: reasoning.map(str::to_string),
                tool_choice: choice.clone(),
                ..ConverseOptions::default()
            };
            let body =
                build_request(&model, &context, &options, CacheRetention::None).expect("request");
            if *choice == Some(ToolChoice::None) {
                assert!(!body.contains_key("toolConfig"));
            } else {
                let expected = if adaptive && choice.is_some() {
                    Some(json!({ "auto": {} }))
                } else {
                    expected.clone()
                };
                assert_eq!(body["toolConfig"].get("toolChoice").cloned(), expected);
                assert_eq!(
                    body["toolConfig"]["tools"],
                    json!([{ "toolSpec": {
                    "name": "read", "description": "Read a file", "inputSchema": { "json": { "type": "object" } },
                } }])
                );
            }
            let no_tools = Context {
                tools: None,
                ..context.clone()
            };
            let body =
                build_request(&model, &no_tools, &options, CacheRetention::None).expect("request");
            assert!(!body.contains_key("toolConfig"));
        }
    }
}
