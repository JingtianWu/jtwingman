use super::*;
use crate::compat::resolve_compat;
use crate::model::CompletionsModel;
use crate::test_support::assistant;
use crate::test_support::model;
use crate::test_support::tool_call;
use crate::test_support::user;
use pretty_assertions::assert_eq;

fn replayed(model: &CompletionsModel, messages: Vec<Value>, context: &Context) -> Vec<Value> {
    let mut messages = messages;
    apply_completions_replay(&mut messages, context, model, &resolve_compat(model));
    messages
}

fn empty_context() -> Context {
    Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    }
}

fn with_reasoning() -> Value {
    json!({
        "role": "assistant",
        "content": "Done.",
        "reasoning_content": "Thought.",
        "reasoning_details": [{ "type": "reasoning.text", "text": "Thought." }],
    })
}

#[test]
fn stock_openai_gets_no_reasoning_replay() {
    let openai = model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    );
    assert_eq!(
        replayed(&openai, vec![with_reasoning()], &empty_context()),
        vec![json!({ "role": "assistant", "content": "Done." })]
    );
}

#[test]
fn deepseek_keeps_reasoning_content_only() {
    let deepseek = model(
        "deepseek",
        "deepseek-v4-flash",
        "https://api.deepseek.com",
        "deepseek-native",
    );
    assert_eq!(
        replayed(&deepseek, vec![with_reasoning()], &empty_context()),
        vec![json!({ "role": "assistant", "content": "Done.", "reasoning_content": "Thought." })]
    );
}

#[test]
fn openrouter_keeps_details_and_drops_empty_reasoning() {
    let openrouter = model(
        "openrouter",
        "deepseek/deepseek-r1",
        "https://openrouter.ai/api/v1",
        "openrouter",
    );
    let message = json!({
        "role": "assistant",
        "content": "Done.",
        "reasoning_content": "",
        "reasoning_text": "Thought.",
        "reasoning_details": [{ "type": "reasoning.text", "text": "Thought." }],
    });
    assert_eq!(
        replayed(&openrouter, vec![message], &empty_context()),
        vec![json!({
            "role": "assistant",
            "content": "Done.",
            "reasoning": "Thought.",
            "reasoning_details": [{ "type": "reasoning.text", "text": "Thought." }],
        })]
    );
}

#[test]
fn gemini_3_replays_tool_call_signatures_and_skips_the_validator_for_others() {
    let gemini = model(
        "google",
        "gemini-3-pro-preview",
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "google-generative-ai",
    );
    let mut own = assistant(&gemini, vec![tool_call("call_1", "read", json!({}))]);
    if let AssistantBlock::ToolCall(call) = &mut own.content[0] {
        call.thought_signature = Some("c2lnbmF0dXJl".to_string());
    }
    let context = Context {
        system_prompt: None,
        messages: vec![user("go"), Message::Assistant(own)],
        tools: None,
    };
    let messages = vec![
        json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "call_1", "type": "function" }] }),
        json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "call_2", "type": "function" }] }),
    ];
    let replayed = replayed(&gemini, messages, &context);
    assert_eq!(
        (
            replayed[0]["tool_calls"][0]["extra_content"].clone(),
            replayed[1]["tool_calls"][0]["extra_content"].clone(),
        ),
        (
            json!({ "google": { "thought_signature": "c2lnbmF0dXJl" } }),
            json!({ "google": { "thought_signature": "skip_thought_signature_validator" } }),
        )
    );
}

#[test]
fn strict_endpoints_get_role_and_string_content_only() {
    let messages = vec![json!({
        "role": "user",
        "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }],
        "name": "x",
    })];
    assert_eq!(
        flatten_to_string_content(strip_to_role_content(messages)),
        vec![json!({ "role": "user", "content": "a\nb" })]
    );
    // Content with an image keeps its parts.
    let image = vec![
        json!({ "role": "user", "content": [{ "type": "image_url", "image_url": { "url": "u" } }] }),
    ];
    assert_eq!(flatten_to_string_content(image.clone()), image);
}
