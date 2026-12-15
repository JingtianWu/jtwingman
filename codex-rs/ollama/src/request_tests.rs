use super::*;
use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::UserMessage;
use codex_protocol::openai_models::InputModality;
use pretty_assertions::assert_eq;

fn model(provider: &str, id: &str, base_url: &str, reasoning: Option<bool>) -> OllamaModel {
    OllamaModel {
        provider: provider.to_string(),
        id: id.to_string(),
        base_url: base_url.to_string(),
        reasoning,
        input: vec![InputModality::Text, InputModality::Image],
        context_tokens: Some(32_768),
    }
}

fn assistant(content: Vec<AssistantBlock>) -> Message {
    let value = json!({
        "role": "assistant",
        "content": [],
        "api": "ollama",
        "provider": "ollama",
        "model": "m",
        "usage": serde_json::to_value(codex_protocol::conversation::Usage::default()).unwrap_or_default(),
        "stopReason": "toolUse",
        "timestamp": 0,
    });
    let mut message: Message = serde_json::from_value(value).expect("an assistant message");
    if let Message::Assistant(assistant) = &mut message {
        assistant.content = content;
    }
    message
}

fn context() -> Context {
    Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![
            Message::User(UserMessage {
                content: UserContent::Blocks(vec![
                    InputBlock::Text(TextContent {
                        text: "look".to_string(),
                        text_signature: None,
                    }),
                    InputBlock::Image(ImageContent {
                        data: "aW1n".to_string(),
                        mime_type: "image/png".to_string(),
                    }),
                ]),
                timestamp: 0,
                runtime_context_carrier: None,
                runtime_context_carrier_retained: None,
            }),
            assistant(vec![
                AssistantBlock::Thinking(ThinkingContent {
                    thinking: "hmm".to_string(),
                    thinking_signature: None,
                    redacted: None,
                }),
                AssistantBlock::Text(TextContent {
                    text: "reading".to_string(),
                    text_signature: None,
                }),
                AssistantBlock::ToolCall(ToolCall {
                    is_async: false,
                    id: "call_1".to_string(),
                    name: "functions.read".to_string(),
                    arguments: json!({ "path": "a" })
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                    thought_signature: None,
                    execution_mode: None,
                }),
            ]),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "call_1".to_string(),
                tool_name: "read".to_string(),
                content: Vec::new(),
                details: None,
                is_error: true,
                timestamp: 0,
            }),
        ],
        tools: Some(vec![
            Tool {
                name: "zeta".to_string(),
                description: String::new(),
                parameters: json!({ "type": "object" }),
            },
            Tool {
                name: "read".to_string(),
                description: "Reads".to_string(),
                parameters: json!({ "type": "object", "properties": { "path": { "type": "string", "pattern": "^a" } } }),
            },
        ]),
    }
}

#[test]
fn a_local_request_carries_the_conversation_tools_and_context() {
    let request = build_request(
        &model(
            "ollama",
            "ollama/qwen3",
            "http://127.0.0.1:11434",
            Some(true),
        ),
        &context(),
        &RequestOptions {
            thinking_level: Some("max".to_string()),
            max_tokens: None,
        },
    );
    assert_eq!(
        Value::Object(request.payload),
        json!({
            "model": "qwen3",
            "messages": [
                { "role": "system", "content": "Be brief." },
                { "role": "user", "content": "look", "images": ["aW1n"] },
                { "role": "assistant", "content": "reading", "thinking": "hmm", "tool_calls": [
                    { "function": { "name": "read", "arguments": { "path": "a" } }, "id": "call_1" },
                ]},
                { "role": "tool", "content": "[tool error] (no tool output)", "tool_call_id": "call_1", "tool_name": "read" },
            ],
            "stream": true,
            "tools": [
                { "type": "function", "function": { "name": "read", "description": "Reads", "parameters": { "type": "object", "properties": { "path": { "type": "string" } } } } },
                { "type": "function", "function": { "name": "zeta", "description": "", "parameters": { "type": "object", "properties": {} } } },
            ],
            "options": { "num_ctx": 32768 },
            "truncate": false,
            "shift": false,
            "think": "high",
        })
    );
}

#[test]
fn hosted_requests_keep_the_servers_window_and_may_think_at_max() {
    let request = build_request(
        &model(
            "ollama-cloud",
            "deepseek-v4-pro",
            "https://ollama.com",
            None,
        ),
        &Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        &RequestOptions {
            thinking_level: Some("max".to_string()),
            max_tokens: Some(100),
        },
    );
    assert_eq!(
        (
            request.payload.get("truncate"),
            &request.payload["think"],
            &request.payload["options"]
        ),
        (
            None,
            &json!("max"),
            &json!({ "num_ctx": 32768, "num_predict": 100 })
        )
    );
    let silent = build_request(
        &model("ollama", "llama3", "http://127.0.0.1:11434", Some(false)),
        &Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        &RequestOptions {
            thinking_level: Some("high".to_string()),
            max_tokens: None,
        },
    );
    assert_eq!(silent.payload.get("think"), None);
}
