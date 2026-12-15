// How the contract's messages map to the Messages API's.

use super::*;
use crate::test_messages::assistant;
use crate::test_messages::image;
use crate::test_messages::input_text;
use crate::test_messages::redacted_thinking;
use crate::test_messages::text;
use crate::test_messages::thinking;
use crate::test_messages::tool_call;
use crate::test_messages::tool_result;
use crate::test_messages::user;
use crate::test_messages::user_blocks;
use codex_protocol::conversation::StopReason;
use pretty_assertions::assert_eq;

fn assistant_content(messages: &[Message], replay_thinking_enabled: bool) -> Value {
    let converted = convert_messages(
        messages,
        replay_thinking_enabled,
        false,
        /*allow_empty_signature*/ false,
    )
    .expect("converts")
    .0;
    converted
        .into_iter()
        .find(|message| message["role"] == "assistant")
        .map(|message| message["content"].clone())
        .unwrap_or_default()
}

fn tool_result_block(messages: &[Message]) -> Value {
    let converted = convert_messages(messages, true, false, /*allow_empty_signature*/ false)
        .expect("converts")
        .0;
    converted
        .iter()
        .filter(|message| message["role"] == "user")
        .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
        .find(|block| block["type"] == "tool_result")
        .unwrap_or_default()
}

#[test]
fn replays_empty_thinking_signatures_as_text() {
    let messages = [
        user("first"),
        Message::Assistant(assistant(vec![thinking("private analysis", Some(" "))])),
        user("second"),
    ];
    assert_eq!(
        assistant_content(&messages, true),
        json!([{ "type": "text", "text": "private analysis" }])
    );
}

#[test]
fn preserves_provider_signed_thinking_and_drops_reasoning_content_placeholders() {
    let messages = [
        user("hello"),
        Message::Assistant(assistant(vec![
            thinking("keep signed", Some("sig_1")),
            thinking("", Some("sig_omitted")),
            thinking("synthetic", Some("reasoning_content")),
        ])),
        user("again"),
    ];
    assert_eq!(
        assistant_content(&messages, true),
        json!([
            { "type": "thinking", "thinking": "keep signed", "signature": "sig_1" },
            { "type": "thinking", "thinking": "", "signature": "sig_omitted" },
        ])
    );
}

#[test]
fn omits_completed_turn_thinking_when_thinking_is_off() {
    let turn = |visible: Option<&str>| {
        let mut content = vec![
            thinking("private reasoning", Some("sig_1")),
            redacted_thinking("opaque_1"),
        ];
        content.extend(visible.map(text));
        [
            user("hello"),
            Message::Assistant(assistant(content)),
            user("again"),
        ]
    };
    assert_eq!(
        assistant_content(&turn(None), false),
        json!([{ "type": "text", "text": OMITTED_REASONING_TEXT }])
    );
    assert_eq!(
        assistant_content(&turn(Some("Visible answer.")), false),
        json!([{ "type": "text", "text": "Visible answer." }])
    );
    assert_eq!(
        assistant_content(&turn(None), true),
        json!([
            { "type": "thinking", "thinking": "private reasoning", "signature": "sig_1" },
            { "type": "redacted_thinking", "data": "opaque_1" },
        ])
    );
}

#[test]
fn preserves_signed_thinking_for_an_active_tool_turn() {
    let mut tool_turn = assistant(vec![
        thinking("call lookup", Some("sig_tool")),
        tool_call("call_1", "lookup"),
    ]);
    tool_turn.stop_reason = StopReason::ToolUse;
    let messages = [
        user("look it up"),
        Message::Assistant(tool_turn),
        tool_result("call_1", "lookup", vec![input_text("42")], false),
    ];
    assert_eq!(
        assistant_content(&messages, false),
        json!([
            { "type": "thinking", "thinking": "call lookup", "signature": "sig_tool" },
            { "type": "tool_use", "id": "call_1", "name": "lookup", "input": {} },
        ])
    );
}

#[test]
fn redacted_thinking_needs_its_signature() {
    let messages = [
        user("hello"),
        Message::Assistant(assistant(vec![redacted_thinking("")])),
    ];
    assert_eq!(
        convert_messages(&messages, true, false, /*allow_empty_signature*/ false)
            .map(|(messages, _)| messages),
        Err("redacted thinking block is missing its opaque signature".to_string())
    );
}

#[test]
fn preserves_mixed_text_and_image_tool_result_order() {
    let messages = [
        Message::Assistant(assistant(vec![tool_call("call_1", "lookup")])),
        tool_result(
            "call_1",
            "lookup",
            vec![
                input_text("before image"),
                image("aW1hZ2U=", "image/png"),
                input_text("after image"),
            ],
            false,
        ),
    ];
    assert_eq!(
        tool_result_block(&messages)["content"],
        json!([
            { "type": "text", "text": "before image" },
            {
                "type": "image",
                "source": { "type": "base64", "media_type": "image/png", "data": "aW1hZ2U=" },
            },
            { "type": "text", "text": "after image" },
        ])
    );
}

#[test]
fn image_only_tool_results_get_a_text_lead() {
    let messages = [
        Message::Assistant(assistant(vec![tool_call("call_1", "screenshot")])),
        tool_result(
            "call_1",
            "screenshot",
            vec![image("aW1hZ2U=", "image/jpeg")],
            false,
        ),
    ];
    assert_eq!(
        tool_result_block(&messages)["content"][0],
        json!({ "type": "text", "text": ATTACHED_IMAGE_TEXT })
    );
}

#[test]
fn does_not_emit_images_or_placeholders_for_payload_less_tool_media() {
    let messages = [
        Message::Assistant(assistant(vec![tool_call("call_husk", "screenshot")])),
        tool_result(
            "call_husk",
            "screenshot",
            vec![image("", "image/png")],
            false,
        ),
    ];
    assert_eq!(tool_result_block(&messages)["content"], json!(""));
}

#[test]
fn replaces_empty_error_tool_results_with_non_empty_content() {
    for output in ["", " \n\t "] {
        let messages = [
            Message::Assistant(assistant(vec![tool_call("call_1", "lookup")])),
            tool_result("call_1", "lookup", vec![input_text(output)], true),
        ];
        let block = tool_result_block(&messages);
        assert_eq!(block["content"], json!(TOOL_ERROR_WITHOUT_OUTPUT_TEXT));
        assert_eq!(block["is_error"], json!(true));
    }
}

#[test]
fn groups_consecutive_tool_results_into_one_user_message() {
    let messages = [
        Message::Assistant(assistant(vec![
            tool_call("call_1", "lookup"),
            tool_call("call_2", "lookup"),
        ])),
        tool_result("call_1", "lookup", vec![input_text("1")], false),
        tool_result("call_2", "lookup", vec![input_text("2")], false),
        user("next"),
    ];
    let converted = convert_messages(&messages, true, false, /*allow_empty_signature*/ false)
        .expect("converts")
        .0;
    assert_eq!(converted.len(), 3);
    assert_eq!(
        converted[1],
        json!({
            "role": "user",
            "content": [
                { "type": "tool_result", "tool_use_id": "call_1", "content": "1", "is_error": false },
                { "type": "tool_result", "tool_use_id": "call_2", "content": "2", "is_error": false },
            ],
        })
    );
    assert_eq!(converted[2], json!({ "role": "user", "content": "next" }));
}

#[test]
fn skips_blank_user_messages_and_blocks() {
    let messages = [
        user("  "),
        user_blocks(vec![input_text(" "), input_text("look")]),
    ];
    assert_eq!(
        convert_messages(&messages, true, false, /*allow_empty_signature*/ false)
            .map(|(messages, _)| messages),
        Ok(vec![json!({
            "role": "user",
            "content": [{ "type": "text", "text": "look" }],
        })])
    );
}

#[test]
fn rejects_image_types_anthropic_cannot_read() {
    let messages = [user_blocks(vec![image("aW1hZ2U=", "image/heic")])];
    assert_eq!(
        convert_messages(&messages, true, false, /*allow_empty_signature*/ false)
            .map(|(messages, _)| messages),
        Err("Unsupported Anthropic image media type: image/heic".to_string())
    );
}

#[test]
fn limits_the_decoded_size_of_a_request_s_images() {
    // Each image decodes to just over half the limit.
    let half = "A".repeat(INLINE_IMAGES_DECODE_SAFETY_BYTES / 3 * 2 + 4);
    let messages = [
        user_blocks(vec![image(&half, "image/png")]),
        user_blocks(vec![image(&half, "image/png")]),
    ];
    assert_eq!(
        convert_messages(&messages, true, false, /*allow_empty_signature*/ false)
            .map(|(messages, _)| messages),
        Err("Anthropic inline images exceed the 64 MB aggregate decoded safety limit.".to_string())
    );
}

#[test]
fn estimates_decoded_base64_size() {
    assert_eq!(estimate_base64_decoded_bytes(""), 0);
    assert_eq!(estimate_base64_decoded_bytes("aW1hZ2U="), 5);
    assert_eq!(estimate_base64_decoded_bytes("aW1h\nZ2U=\n"), 5);
    assert_eq!(estimate_base64_decoded_bytes("aW1hZw=="), 4);
}
