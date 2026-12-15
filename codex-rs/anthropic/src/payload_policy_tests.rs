// Prompt caching and the request side of server-side fallback.

use super::*;
use crate::request::AnthropicOptions;
use crate::request::build_request;
use crate::test_messages::assistant;
use crate::test_messages::input_text;
use crate::test_messages::tool_call;
use crate::test_messages::tool_result;
use crate::test_messages::user;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use codex_protocol::openai_models::InputModality;
use pretty_assertions::assert_eq;

fn model(id: &str) -> AnthropicModel {
    AnthropicModel {
        provider: "anthropic".to_string(),
        id: id.to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: vec![InputModality::Text],
        max_tokens: 4096,
        base_url: "https://api.anthropic.com".to_string(),
    }
}

fn context(messages: Vec<Message>) -> Context {
    Context {
        system_prompt: None,
        messages,
        tools: None,
    }
}

fn request(model: &AnthropicModel, context: &Context) -> (Value, Option<String>) {
    let request = build_request(
        model,
        context,
        AnthropicOptions {
            thinking_enabled: Some(true),
            ..AnthropicOptions::default()
        },
    )
    .expect("builds");
    (Value::Object(request.payload), request.beta_header)
}

fn carrier(text: &str) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 1,
        runtime_context_carrier: Some(true),
        runtime_context_carrier_retained: None,
    })
}

#[test]
fn anchors_the_message_cache_breakpoint_before_transient_runtime_context() {
    let context = Context {
        system_prompt: Some("system".to_string()),
        ..context(vec![
            user("stable question"),
            carrier("transient current-turn metadata"),
        ])
    };
    let (payload, _) = request(&model("claude-sonnet-4-6"), &context);
    assert_eq!(
        payload["system"],
        json!([{ "type": "text", "text": "system", "cache_control": { "type": "ephemeral" } }])
    );
    assert_eq!(
        payload["messages"][0]["content"],
        json!([{
            "type": "text",
            "text": "stable question",
            "cache_control": { "type": "ephemeral" },
        }])
    );
    assert_eq!(
        payload["messages"][1]["content"],
        json!("transient current-turn metadata")
    );
}

#[test]
fn models_that_keep_runtime_context_cache_through_it() {
    let (payload, _) = request(
        &model("claude-opus-5-5"),
        &context(vec![
            user("stable question"),
            carrier("current-turn metadata"),
        ]),
    );
    assert_eq!(payload["messages"][0]["content"], json!("stable question"));
    assert_eq!(
        payload["messages"][1]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );
}

#[test]
fn caches_through_the_newer_tool_result_and_the_last_user_text() {
    let (payload, _) = request(
        &model("claude-sonnet-4-6"),
        &context(vec![
            user("look it up"),
            Message::Assistant(assistant(vec![tool_call("call_1", "lookup")])),
            tool_result("call_1", "lookup", vec![input_text("42")], false),
        ]),
    );
    assert_eq!(
        payload["messages"][0]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );
    assert_eq!(
        payload["messages"][2]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );
}

#[test]
fn marks_only_the_last_tool() {
    let context = Context {
        tools: Some(
            ["zeta_lookup", "alpha_lookup"]
                .map(|name| Tool {
                    name: name.to_string(),
                    description: format!("Look up {name}"),
                    parameters: json!({ "type": "object", "properties": {} }),
                })
                .to_vec(),
        ),
        ..context(vec![user("hello")])
    };
    let (payload, _) = request(&model("claude-sonnet-4-6"), &context);
    assert_eq!(payload["tools"][0]["name"], json!("alpha_lookup"));
    assert_eq!(payload["tools"][0].get("cache_control"), None);
    assert_eq!(
        payload["tools"][1]["cache_control"],
        json!({ "type": "ephemeral" })
    );
}

#[test]
fn sends_server_side_fallbacks_for_direct_api_key_requests() {
    for id in [
        "claude-sonnet-5-5",
        "claude-fable-5",
        "claude-opus-5",
        "claude-opus-5-5",
    ] {
        let (payload, beta_header) = request(&model(id), &context(vec![user("hello")]));
        assert_eq!(payload["fallbacks"], json!(SERVER_SIDE_FALLBACKS), "{id}");
        assert!(
            beta_header.as_deref().is_some_and(|betas| betas
                .split(',')
                .any(|beta| beta == SERVER_SIDE_FALLBACK_BETA)),
            "{id}: {beta_header:?}"
        );
    }
}

#[test]
fn omits_server_side_fallbacks_off_the_direct_api() {
    let cases = [
        AnthropicModel {
            base_url: "https://proxy.example.com/v1".to_string(),
            ..model("claude-fable-5")
        },
        AnthropicModel {
            provider: "anthropic-vertex".to_string(),
            ..model("claude-fable-5")
        },
        model("claude-sonnet-4-6"),
    ];
    for model in cases {
        let (payload, beta_header) = request(&model, &context(vec![user("hello")]));
        assert_eq!(payload.get("fallbacks"), None, "{model:?}");
        assert!(
            !beta_header
                .unwrap_or_default()
                .contains(SERVER_SIDE_FALLBACK_BETA),
            "{model:?}"
        );
    }
}

#[test]
fn binds_adaptive_thinking_only_on_direct_requests() {
    let (direct, direct_betas) = request(&model("claude-sonnet-4-6"), &context(vec![user("hi")]));
    assert_eq!(
        direct["thinking"]["block_binding"],
        json!({ "prefix_mismatch_behavior": "drop_block" })
    );
    assert_eq!(
        direct_betas.as_deref(),
        Some(THINKING_BINDING_CONTROLS_BETA)
    );

    let proxied = AnthropicModel {
        base_url: "https://proxy.example.com/v1".to_string(),
        ..model("claude-sonnet-4-6")
    };
    let (payload, betas) = request(&proxied, &context(vec![user("hi")]));
    assert_eq!(payload["thinking"].get("block_binding"), None);
    assert_eq!(betas, None);
}

#[test]
fn older_models_ask_for_interleaved_thinking() {
    let haiku = AnthropicModel {
        max_tokens: 64_000,
        ..model("claude-haiku-4-5")
    };
    let (payload, betas) = request(&haiku, &context(vec![user("hi")]));
    assert_eq!(payload["thinking"]["type"], json!("enabled"));
    assert_eq!(betas.as_deref(), Some(INTERLEAVED_THINKING_BETA));
}

#[test]
fn direct_requests_need_anthropic_s_public_host() {
    assert!(is_direct_anthropic_model(&model("claude-opus-5")));
    for base_url in ["http://127.0.0.1:8080", "not a url"] {
        assert!(!is_direct_anthropic_model(&AnthropicModel {
            base_url: base_url.to_string(),
            ..model("claude-opus-5")
        }));
    }
}

#[test]
fn a_thinking_request_through_anthropic_or_cloudflare_ends_on_the_user_turn() {
    let conversation = context(vec![
        user("hi"),
        Message::Assistant(assistant(vec![crate::test_messages::text("prefill")])),
    ]);
    let roles = |provider: &str, thinking: bool| {
        let model = AnthropicModel {
            provider: provider.to_string(),
            ..model("claude-sonnet-4-6")
        };
        let request = build_request(
            &model,
            &conversation,
            AnthropicOptions {
                thinking_enabled: Some(thinking),
                ..AnthropicOptions::default()
            },
        )
        .expect("builds");
        request.payload["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["role"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(roles("cloudflare-ai-gateway", true), vec!["user"]);
    assert_eq!(roles("anthropic", true), vec!["user"]);
    // Without thinking, or through another provider, the prefill stays.
    assert_eq!(
        roles("cloudflare-ai-gateway", false),
        vec!["user", "assistant"]
    );
    assert_eq!(roles("minimax", true), vec!["user", "assistant"]);
}

#[test]
fn a_trailing_assistant_turn_that_calls_tools_is_kept() {
    let mut payload = json!({
        "thinking": { "type": "adaptive" },
        "messages": [
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "x", "input": {} }] },
            { "role": "assistant", "content": [{ "type": "text", "text": "prefill" }] },
        ],
    });
    strip_thinking_prefill(
        &AnthropicModel {
            provider: "cloudflare-ai-gateway".to_string(),
            ..model("claude-sonnet-4-6")
        },
        payload.as_object_mut().expect("object"),
    );
    assert_eq!(payload["messages"].as_array().map(Vec::len), Some(2));
}
