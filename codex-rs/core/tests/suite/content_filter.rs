//! Content-filter retries retain delivered output and append catalog guidance after each block.

use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn content_filter_guidance_is_appended_after_each_block() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let guidance = "Your previous response was blocked. Offer a permitted alternative.";
    let test = test_codex()
        .with_config(|config| {
            config.model_provider.stream_max_retries = Some(2);
        })
        .with_model_info_override("gpt-5.6-terra", move |model| {
            model
                .model_messages
                .as_mut()
                .expect("catalog messages")
                .content_filter_guidance = Some(guidance.to_string());
        })
        .build_with_auto_env(&server)
        .await?;
    let blocked = json!({
        "type": "response.incomplete",
        "response": { "incomplete_details": { "reason": "content_filter" } }
    });
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("blocked-response"),
                ev_assistant_message("partial-message", "I can help with this topic."),
                blocked.clone(),
            ]),
            sse(vec![ev_response_created("blocked-again-response"), blocked]),
            sse(vec![
                ev_response_created("recovery-response"),
                ev_assistant_message(
                    "alternative-message",
                    "I can help with a permitted alternative.",
                ),
                ev_completed("recovery-response"),
            ]),
        ],
    )
    .await;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Help me with this topic.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    wait_for_event(&test.codex, |event| {
        assert!(!matches!(event, EventMsg::Error(_)), "{event:?}");
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let guidance_message =
        format!("<content_filter_guidance>\n{guidance}\n</content_filter_guidance>");
    let guidance_count = |index: usize| {
        requests[index]
            .message_input_texts("developer")
            .iter()
            .filter(|text| **text == guidance_message)
            .count()
    };
    assert_eq!(
        (guidance_count(0), guidance_count(1), guidance_count(2)),
        (0, 1, 2)
    );
    // Output delivered before the block stays in the conversation.
    assert!(requests[1].body_contains_text("I can help with this topic."));
    Ok(())
}
