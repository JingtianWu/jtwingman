use super::*;
use crate::compat::resolve_compat;
use crate::test_support::assistant;
use crate::test_support::input_text;
use crate::test_support::model;
use crate::test_support::text;
use crate::test_support::tool_call;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::with_compat;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;

fn context(system_prompt: Option<&str>, messages: Vec<Message>) -> Context {
    Context {
        system_prompt: system_prompt.map(str::to_string),
        messages,
        tools: None,
    }
}

fn convert(model: &CompletionsModel, context: &Context) -> Vec<Value> {
    convert_messages(model, context, &resolve_compat(model)).0
}

fn openai() -> CompletionsModel {
    model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    )
}

#[test]
fn the_system_prompt_is_a_developer_message_only_for_reasoning_models_that_take_one() {
    let mut reasoning = openai();
    reasoning.reasoning = true;
    let context = context(Some("Be brief."), vec![user("hi")]);
    assert_eq!(
        convert(&reasoning, &context),
        vec![
            json!({ "role": "developer", "content": "Be brief." }),
            json!({ "role": "user", "content": "hi" }),
        ]
    );
    let mut local = model("vllm", "qwen3", "http://127.0.0.1:8000/v1", "local");
    local.reasoning = true;
    assert_eq!(
        convert(&local, &context)[0],
        json!({ "role": "system", "content": "Be brief." })
    );
}

#[test]
fn an_assistant_turn_replays_text_reasoning_and_tool_calls() {
    let mut deepseek = model(
        "deepseek",
        "deepseek-v4",
        "https://api.deepseek.com",
        "deepseek-native",
    );
    deepseek.reasoning = true;
    let turn = assistant(
        &deepseek,
        vec![
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "Look first.".to_string(),
                thinking_signature: Some("reasoning_content".to_string()),
                redacted: None,
            }),
            text("Reading."),
            text("  "),
            tool_call("call_1", "read", json!({ "path": "a.txt" })),
        ],
    );
    let context = context(
        None,
        vec![
            user("read a.txt"),
            Message::Assistant(turn),
            tool_result("call_1", "read", vec![input_text("contents")]),
        ],
    );
    assert_eq!(
        convert(&deepseek, &context)[1..],
        [
            json!({
                "role": "assistant",
                "content": "Reading.",
                "reasoning_content": "Look first.",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read", "arguments": "{\"path\":\"a.txt\"}" },
                }],
            }),
            json!({ "role": "tool", "content": "contents", "tool_call_id": "call_1" }),
        ]
    );
}

#[test]
fn deepseek_gets_empty_reasoning_content_on_turns_without_reasoning() {
    let mut deepseek = model(
        "deepseek",
        "deepseek-v4",
        "https://api.deepseek.com",
        "deepseek-native",
    );
    deepseek.reasoning = true;
    let context = context(
        None,
        vec![
            user("hi"),
            Message::Assistant(assistant(&deepseek, vec![text("Hello.")])),
            user("bye"),
        ],
    );
    assert_eq!(
        convert(&deepseek, &context)[1],
        json!({ "role": "assistant", "content": "Hello.", "reasoning_content": "" })
    );
}

#[test]
fn tool_results_name_their_tool_and_show_images_in_a_following_user_turn() {
    let mut vision = with_compat(
        openai(),
        json!({
            "requiresToolResultName": true,
            "requiresAssistantAfterToolResult": true,
        }),
    );
    vision.input.push(InputModality::Image);
    let image = InputBlock::Image(ImageContent {
        data: "AAAA".to_string(),
        mime_type: "image/png".to_string(),
    });
    let context = context(
        None,
        vec![
            user("look"),
            Message::Assistant(assistant(
                &vision,
                vec![
                    tool_call("call_1", "shot", json!({})),
                    tool_call("call_2", "noop", json!({})),
                ],
            )),
            tool_result("call_1", "shot", vec![image]),
            tool_result("call_2", "noop", Vec::new()),
            user("thanks"),
        ],
    );
    assert_eq!(
        convert(&vision, &context)[2..],
        [
            json!({ "role": "tool", "content": "(see attached image)", "tool_call_id": "call_1", "name": "shot" }),
            json!({ "role": "tool", "content": "(no output)", "tool_call_id": "call_2", "name": "noop" }),
            json!({ "role": "assistant", "content": "I have processed the tool results." }),
            json!({ "role": "user", "content": [
                { "type": "text", "text": "Image(s) from tool result #1 (shot):" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } },
            ]}),
            json!({ "role": "user", "content": "thanks" }),
        ]
    );
}

#[test]
fn a_user_turn_after_tool_results_follows_an_assistant_turn_where_required() {
    let model = with_compat(
        openai(),
        json!({ "requiresAssistantAfterToolResult": true }),
    );
    let context = context(
        None,
        vec![
            user("go"),
            Message::Assistant(assistant(
                &model,
                vec![tool_call("call_1", "run", json!({}))],
            )),
            tool_result("call_1", "run", vec![input_text("ok")]),
            user("next"),
        ],
    );
    let converted = convert(&model, &context);
    assert_eq!(converted[1]["content"], json!(""));
    assert_eq!(
        converted[3..],
        [
            json!({ "role": "assistant", "content": "I have processed the tool results." }),
            json!({ "role": "user", "content": "next" }),
        ]
    );
}

#[test]
fn responses_call_ids_keep_only_the_call_id() {
    assert_eq!(
        normalize_tool_call_id("call_abc|fc_0123456789abcdef", "deepseek"),
        "call_abc"
    );
    assert_eq!(normalize_tool_call_id("call.é|item", "x"), "call__");
    let long = "c".repeat(50);
    assert_eq!(normalize_tool_call_id(&long, "openai").len(), 40);
    assert_eq!(normalize_tool_call_id(&long, "deepseek"), long);
}

#[test]
fn runtime_context_carriers_cannot_anchor_the_cache() {
    let carrier = Message::User(UserMessage {
        content: UserContent::Text("context".to_string()),
        timestamp: 0,
        runtime_context_carrier: Some(true),
        runtime_context_carrier_retained: None,
    });
    let context = context(Some("sys"), vec![user("hi"), carrier]);
    let (_, opt_outs) = convert_messages(&openai(), &context, &resolve_compat(&openai()));
    assert_eq!(opt_outs, HashSet::from([2]));
}
