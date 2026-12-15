use codex_protocol::conversation::Message;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;

use super::*;

fn model() -> RadiusModel {
    RadiusModel {
        provider: "radius".to_string(),
        id: "balanced".to_string(),
        base_url: "https://api.radius.test/v1".to_string(),
    }
}

#[test]
fn the_contract_context_goes_out_as_it_is_with_pis_options() {
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![Message::User(UserMessage {
            content: UserContent::Text("hi".to_string()),
            timestamp: 7,
            runtime_context_carrier: None,
            runtime_context_carrier_retained: None,
        })],
        tools: None,
    };
    let body = build_request(
        &model(),
        &context,
        &RequestOptions {
            reasoning: Some("high".to_string()),
            max_tokens: None,
            session_id: Some("s1".to_string()),
        },
    )
    .expect("builds");
    assert_eq!(
        body,
        json!({
            "model": "balanced",
            "context": {
                "systemPrompt": "Be brief.",
                "messages": [{ "role": "user", "content": "hi", "timestamp": 7 }],
            },
            "options": { "reasoning": "high", "sessionId": "s1" },
        })
    );
}

#[test]
fn disabled_reasoning_is_left_out() {
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    let body = build_request(
        &model(),
        &context,
        &RequestOptions {
            reasoning: Some("off".to_string()),
            ..RequestOptions::default()
        },
    )
    .expect("builds");
    assert_eq!(body["options"], json!({}));
}
