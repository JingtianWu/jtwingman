use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::Usage;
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
        input: vec!["text".to_string(), "image".to_string()],
    }
}

fn user(text: &str) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

fn assistant(model_id: &str, content: Vec<AssistantBlock>) -> Message {
    Message::Assistant(AssistantMessage {
        content,
        api: "google-generative-ai".to_string(),
        provider: "google".to_string(),
        model: model_id.to_string(),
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
        timestamp: 0,
    })
}

fn call(id: &str, signature: Option<&str>) -> AssistantBlock {
    AssistantBlock::ToolCall(ToolCall {
        is_async: false,
        id: id.to_string(),
        name: "read".to_string(),
        arguments: Map::from_iter([("path".to_string(), json!(id))]),
        thought_signature: signature.map(str::to_string),
        execution_mode: None,
    })
}

fn result(id: &str, image: bool) -> Message {
    let mut content = vec![InputBlock::Text(TextContent {
        text: format!("{id} done"),
        text_signature: None,
    })];
    if image {
        content.push(InputBlock::Image(
            codex_protocol::conversation::ImageContent {
                data: "aW1n".to_string(),
                mime_type: "image/png".to_string(),
            },
        ));
    }
    Message::ToolResult(ToolResultMessage {
        tool_call_id: id.to_string(),
        tool_name: "read".to_string(),
        content,
        details: None,
        is_error: false,
        timestamp: 0,
    })
}

#[test]
fn a_same_model_turn_replays_its_thoughts_calls_and_results() {
    let model = model("gemini-3-pro");
    let contents = project_messages(
        &model,
        &[
            user("read both"),
            assistant(
                "gemini-3-pro",
                vec![
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "plan".to_string(),
                        thinking_signature: Some("c2ln".to_string()),
                        redacted: None,
                    }),
                    call("a", Some("c2lnYQ==")),
                    call("b", None),
                ],
            ),
            result("a", true),
            result("b", false),
        ],
        true,
    );
    assert_eq!(
        Value::Array(contents),
        json!([
            { "role": "user", "parts": [{ "text": "read both" }] },
            { "role": "model", "parts": [
                { "thought": true, "text": "plan", "thoughtSignature": "c2ln" },
                { "functionCall": { "name": "read", "args": { "path": "a" }, "id": "a" }, "thoughtSignature": "c2lnYQ==" },
                { "functionCall": { "name": "read", "args": { "path": "b" }, "id": "b" }, "thoughtSignature": SKIP_THOUGHT_SIGNATURE_VALIDATOR },
            ] },
            // Both results share one turn; Gemini 3 takes the image inside the response.
            { "role": "user", "parts": [
                { "functionResponse": { "name": "read", "response": { "output": "a done" }, "parts": [{ "inlineData": { "mimeType": "image/png", "data": "aW1n" } }], "id": "a" } },
                { "functionResponse": { "name": "read", "response": { "output": "b done" }, "id": "b" } },
            ] },
        ])
    );
}

#[test]
fn another_models_turn_carries_no_signatures_and_older_models_get_images_after() {
    let model = model("gemini-2.5-flash");
    let contents = project_messages(
        &model,
        &[
            assistant(
                "gemini-3-pro",
                vec![
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "plan".to_string(),
                        thinking_signature: Some("c2ln".to_string()),
                        redacted: None,
                    }),
                    call("a", Some("c2lnYQ==")),
                ],
            ),
            result("a", true),
        ],
        false,
    );
    assert_eq!(
        Value::Array(contents),
        json!([
            { "role": "model", "parts": [
                { "text": "plan" },
                { "functionCall": { "name": "read", "args": { "path": "a" } } },
            ] },
            { "role": "user", "parts": [
                { "functionResponse": { "name": "read", "response": { "output": "a done" } } },
            ] },
            { "role": "user", "parts": [
                { "text": "Tool result image:" },
                { "inlineData": { "mimeType": "image/png", "data": "aW1n" } },
            ] },
        ])
    );
}

#[test]
fn an_empty_conversation_sends_one_blank_turn() {
    assert_eq!(
        project_messages(&model("gemini-3-pro"), &[], false),
        vec![json!({ "role": "user", "parts": [{ "text": " " }] })]
    );
}

#[test]
fn tool_image_metadata_without_bytes_is_not_sent_as_an_attachment() {
    for model_id in ["gemini-2.5-flash", "gemini-3-pro"] {
        for data in ["", " \n\t", "aW1n"] {
            let context = codex_protocol::conversation::Context {
                system_prompt: None,
                messages: vec![
                    assistant(model_id, vec![call("a", None)]),
                    Message::ToolResult(ToolResultMessage {
                        tool_call_id: "a".to_string(),
                        tool_name: "read".to_string(),
                        content: vec![InputBlock::Image(
                            codex_protocol::conversation::ImageContent {
                                data: data.to_string(),
                                mime_type: "image/png".to_string(),
                            },
                        )],
                        details: None,
                        is_error: false,
                        timestamp: 0,
                    }),
                ],
                tools: None,
            };
            let request = crate::request::build_request(
                &model(model_id),
                &context,
                &crate::request::RequestOptions::default(),
            )
            .expect("builds");
            let expected = match (model_id, data) {
                (_, "" | " \n\t") => json!([
                    { "role": "user", "parts": [{ "functionResponse": {
                        "name": "read", "id": "a", "response": { "output": "" },
                    } }] },
                ]),
                ("gemini-2.5-flash", _) => json!([
                    { "role": "user", "parts": [{ "functionResponse": {
                        "name": "read", "id": "a", "response": { "output": "(see attached image)" },
                    } }] },
                    { "role": "user", "parts": [
                        { "text": "Tool result image:" },
                        { "inlineData": { "mimeType": "image/png", "data": "aW1n" } },
                    ] },
                ]),
                _ => json!([
                    { "role": "user", "parts": [{ "functionResponse": {
                        "name": "read", "id": "a", "response": { "output": "(see attached image)" },
                        "parts": [{ "inlineData": { "mimeType": "image/png", "data": "aW1n" } }],
                    } }] },
                ]),
            };
            let contents = request["contents"].as_array().expect("contents");
            assert_eq!(json!(&contents[1..]), expected, "{model_id}: {data:?}");
        }
    }
}
