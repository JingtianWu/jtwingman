use super::*;
use crate::request::build_request;
use crate::request::resolve_simple_options;
use crate::test_messages::assistant;
use crate::test_messages::thinking;
use crate::test_messages::user;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use pretty_assertions::assert_eq;

#[test]
fn kimi_requests_use_their_thinking_contract_and_replay_unsigned_thinking() {
    let mut model = AnthropicModel {
        provider: "kimi".to_string(),
        id: "k3".to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: Vec::new(),
        max_tokens: 131_072,
        base_url: "https://api.kimi.com/coding/".to_string(),
    };
    let mut previous = assistant(vec![thinking("Consider the request.", Some(""))]);
    previous.provider.clone_from(&model.provider);
    previous.model.clone_from(&model.id);
    let context = Context {
        system_prompt: Some("Be helpful.".to_string()),
        messages: vec![
            user("hello"),
            Message::Assistant(previous),
            user("continue"),
        ],
        tools: None,
    };
    for (level, expected) in [
        (None, Some("high")),
        (Some(ThinkingLevel::Low), Some("low")),
        (Some(ThinkingLevel::Medium), Some("high")),
        (Some(ThinkingLevel::Xhigh), Some("max")),
        (Some(ThinkingLevel::Max), Some("max")),
        (Some(ThinkingLevel::Off), None),
    ] {
        let options = resolve_simple_options(
            &model,
            SimpleOptions {
                reasoning: level,
                ..Default::default()
            },
        );
        let payload = build_request(&model, &context, options).unwrap().payload;
        assert_eq!(
            payload.get("output_config"),
            expected.map(|effort| json!({"effort": effort})).as_ref()
        );
        assert_eq!(
            payload["thinking"],
            if expected.is_some() {
                json!({"type": "adaptive", "display": "summarized"})
            } else {
                json!({"type": "disabled"})
            }
        );
        if expected.is_some() {
            assert_eq!(
                payload["messages"][1]["content"][0],
                json!({"type": "thinking", "thinking": "Consider the request.", "signature": ""})
            );
        }
        assert_eq!(
            payload["system"],
            json!([{"type": "text", "text": "Be helpful."}])
        );
        assert!(
            payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|message| {
                    message["content"].as_array().is_none_or(|blocks| {
                        blocks
                            .iter()
                            .all(|block| block.get("cache_control").is_none())
                    })
                })
        );
    }
    model.id = "kimi-for-coding".to_string();
    for (level, expected) in [
        (None, json!({"type": "disabled"})),
        (
            Some(ThinkingLevel::Low),
            json!({"type": "enabled", "budget_tokens": 1024}),
        ),
        (
            Some(ThinkingLevel::Medium),
            json!({"type": "enabled", "budget_tokens": 4096}),
        ),
        (
            Some(ThinkingLevel::High),
            json!({"type": "enabled", "budget_tokens": 8192}),
        ),
    ] {
        let options = resolve_simple_options(
            &model,
            SimpleOptions {
                reasoning: level,
                ..Default::default()
            },
        );
        let payload = build_request(&model, &context, options).unwrap().payload;
        assert_eq!(payload["thinking"], expected);
        assert!(!payload.contains_key("output_config"));
    }
}
