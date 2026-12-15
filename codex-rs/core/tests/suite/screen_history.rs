//! A screenshot from a look is seen only in the turn of the look: the rollout, the chat's item
//! and later turns hold the look's label with a placeholder in the image's place, and on voice
//! the image goes once the reply to the look has ended.

use super::thinking_modes::SCREENSHOT_LABEL;
use super::thinking_modes::SCREENSHOT_PNG;
use super::thinking_modes::desktop_extensions;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_protocol::items::ToolCallItem;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// The rollout's text, once everything recorded so far is written.
pub(super) async fn rollout_text(test: &TestCodex) -> Result<String> {
    let path = test
        .session_configured
        .rollout_path
        .clone()
        .expect("rollout path");
    test.codex.ensure_rollout_materialized().await;
    test.codex.flush_rollout().await?;
    Ok(std::fs::read_to_string(path)?)
}

/// The rollout holds the look's label and none of its screenshot.
async fn assert_rollout_has_no_screenshot(test: &TestCodex) -> Result<()> {
    let rollout = rollout_text(test).await?;
    assert!(
        !rollout.contains(SCREENSHOT_PNG),
        "the rollout holds the screenshot"
    );
    assert!(rollout.contains(SCREENSHOT_LABEL), "the label is kept");
    Ok(())
}

/// A function call output's content parts; a text output is one text part.
fn parts(output: &Value) -> Vec<Value> {
    match &output["output"] {
        Value::Array(parts) => parts.clone(),
        Value::String(text) => vec![json!({"type": "input_text", "text": text})],
        other => panic!("a function call output: {other}"),
    }
}

fn is_image(part: &Value) -> bool {
    part["type"] == "input_image"
}

/// The look's completed chat item, read from the turn's events until it ends.
async fn look_item_until_turn_end(test: &TestCodex, call_id: &str) -> Option<ToolCallItem> {
    let mut item = None;
    wait_for_event(&test.codex, |event| {
        if let EventMsg::ItemCompleted(completed) = event
            && let TurnItem::ToolCall(call) = &completed.item
            && call.id == call_id
        {
            item = Some(call.clone());
        }
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    item
}

/// After slow thinking looks, its next request in the turn carries the screenshot; the next
/// turn's request, the chat's item and the rollout hold the label and a placeholder instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_thinking_looks_screenshot_is_never_saved() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("look-call", "look_at_screen", "{}"),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Notes is open."),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-2", "It was Notes."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_config(|config| {
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(desktop_extensions())
        .build(&server)
        .await?;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "what's on my screen?".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let item = look_item_until_turn_end(&test, "look-call")
        .await
        .expect("the look's item");
    test.submit_text_turn("what was it?").await?;

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let in_turn = parts(&requests[1].function_call_output("look-call"));
    let image = in_turn
        .iter()
        .position(is_image)
        .unwrap_or_else(|| panic!("the screenshot in the look's turn: {in_turn:?}"));
    let later = parts(&requests[2].function_call_output("look-call"));
    assert!(!later.iter().any(is_image), "{later:?}");
    assert_eq!(later.len(), in_turn.len(), "{later:?}");
    assert_eq!(
        later[image - 1]["text"],
        json!(SCREENSHOT_LABEL),
        "{later:?}"
    );
    assert_eq!(later[image]["type"], json!("input_text"), "{later:?}");
    assert!(
        later[image]["text"]
            .as_str()
            .is_some_and(|text| text.contains("omitted")),
        "{later:?}"
    );

    let Some(ToolOutput::Blocks(blocks)) = &item.result else {
        panic!("the look's item keeps its result: {item:?}");
    };
    assert!(
        !blocks
            .iter()
            .any(|block| matches!(block, ToolOutputBlock::Image { .. })),
        "{blocks:?}"
    );
    assert!(
        blocks.iter().any(|block| matches!(
            block,
            ToolOutputBlock::Text { text } if text == SCREENSHOT_LABEL
        )),
        "{blocks:?}"
    );

    assert_rollout_has_no_screenshot(&test).await
}
