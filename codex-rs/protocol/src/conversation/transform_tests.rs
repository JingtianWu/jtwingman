use pretty_assertions::assert_eq;

use super::*;
use crate::conversation::ImageContent;
use crate::conversation::ThinkingContent;
use crate::conversation::Usage;
use crate::conversation::UserMessage;

fn text_only_model() -> ModelRef {
    ModelRef {
        provider: "openai".to_string(),
        api: "openai-completions".to_string(),
        id: "text-only-model".to_string(),
        input: vec![InputModality::Text],
    }
}

fn text(text: &str) -> TextContent {
    TextContent {
        text: text.to_string(),
        text_signature: None,
    }
}

fn user(content: &str, timestamp: i64) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(content.to_string()),
        timestamp,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

fn assistant(content: Vec<AssistantBlock>, stop_reason: StopReason) -> AssistantMessage {
    let model = text_only_model();
    AssistantMessage {
        content,
        api: model.api,
        provider: model.provider,
        model: model.id,
        response_model: None,
        response_id: None,
        provider_replay: None,
        turn_id: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        end_turn: None,
        error_message: None,
        error_code: None,
        error_type: None,
        error_body: None,
        timestamp: 2,
    }
}

fn tool_call(id: &str, is_async: bool) -> AssistantBlock {
    AssistantBlock::ToolCall(ToolCall {
        is_async,
        id: id.to_string(),
        name: "lookup".to_string(),
        arguments: serde_json::Map::new(),
        thought_signature: None,
        execution_mode: None,
    })
}

fn tool_result(tool_call_id: &str, content: Vec<InputBlock>) -> Message {
    Message::ToolResult(ToolResultMessage {
        tool_call_id: tool_call_id.to_string(),
        tool_name: "lookup".to_string(),
        content,
        details: None,
        is_error: false,
        timestamp: 2,
    })
}

fn image(data: &str, mime_type: &str) -> InputBlock {
    InputBlock::Image(ImageContent {
        data: data.to_string(),
        mime_type: mime_type.to_string(),
    })
}

fn transform(messages: &[Message], model: &ModelRef) -> Vec<Message> {
    transform_messages(messages, model, &TransformHooks::default())
}

const FAILED_STOP_REASONS: [StopReason; 2] = [StopReason::Error, StopReason::Aborted];

#[test]
fn failed_partial_text_becomes_one_marker_between_user_turns() {
    for stop_reason in FAILED_STOP_REASONS {
        let before = user("summarize the incident", 1);
        let after = user("what is the weather?", 3);
        let failed = assistant(
            vec![AssistantBlock::Text(text("Starting the incident summary"))],
            stop_reason,
        );
        let messages = vec![
            before.clone(),
            Message::Assistant(failed.clone()),
            after.clone(),
        ];

        let transformed = transform(&messages, &text_only_model());

        let marker = AssistantMessage {
            content: vec![AssistantBlock::Text(text(FAILED_ASSISTANT_REPLAY_TEXT))],
            ..failed
        };
        assert_eq!(transformed, vec![before, Message::Assistant(marker), after]);
    }
}

#[test]
fn failed_tool_call_turn_is_dropped_even_with_partial_text() {
    for stop_reason in FAILED_STOP_REASONS {
        let request = user("run it", 1);
        let failed = assistant(
            vec![
                AssistantBlock::Text(text("Starting the lookup")),
                tool_call("call-1", false),
            ],
            stop_reason,
        );

        let transformed = transform(
            &[request.clone(), Message::Assistant(failed)],
            &text_only_model(),
        );

        assert_eq!(transformed, vec![request]);
    }
}

#[test]
fn failed_turn_without_visible_content_is_dropped_across_a_model_change() {
    let hidden_reasoning = AssistantBlock::Thinking(ThinkingContent {
        thinking: "hidden partial reasoning".to_string(),
        thinking_signature: None,
        redacted: None,
    });
    let contents = [
        vec![],
        vec![hidden_reasoning.clone()],
        vec![AssistantBlock::Text(text(STREAM_ERROR_FALLBACK_TEXT))],
        vec![
            AssistantBlock::Text(text(STREAM_ERROR_FALLBACK_TEXT)),
            hidden_reasoning,
        ],
    ];
    for stop_reason in FAILED_STOP_REASONS {
        for content in contents.clone() {
            let failed = AssistantMessage {
                model: "source-model".to_string(),
                ..assistant(content, stop_reason)
            };
            let next = user("what is the weather?", 3);

            let transformed = transform(
                &[Message::Assistant(failed), next.clone()],
                &text_only_model(),
            );

            assert_eq!(transformed, vec![next]);
        }
    }
}

#[test]
fn same_model_signed_reasoning_is_kept_on_a_length_stop() {
    let message = Message::Assistant(assistant(
        vec![AssistantBlock::Thinking(ThinkingContent {
            thinking: "partial reasoning".to_string(),
            thinking_signature: Some("signed-reasoning".to_string()),
            redacted: None,
        })],
        StopReason::Length,
    ));

    assert_eq!(
        transform(std::slice::from_ref(&message), &text_only_model()),
        vec![message]
    );
}

#[test]
fn blank_reasoning_requires_a_nonempty_signature_for_same_model_replay() {
    for thinking in ["", " \n"] {
        for signature in [None, Some(""), Some("signed-reasoning")] {
            let message = assistant(
                vec![AssistantBlock::Thinking(ThinkingContent {
                    thinking: thinking.to_string(),
                    thinking_signature: signature.map(str::to_string),
                    redacted: None,
                })],
                StopReason::Length,
            );
            let expected = AssistantMessage {
                content: if signature == Some("signed-reasoning") {
                    message.content.clone()
                } else {
                    vec![]
                },
                ..message.clone()
            };

            assert_eq!(
                transform(&[Message::Assistant(message)], &text_only_model()),
                vec![Message::Assistant(expected)]
            );
        }
    }
}

#[test]
fn another_models_reasoning_and_text_replay_as_plain_text() {
    let source = AssistantMessage {
        model: "source-model".to_string(),
        ..assistant(
            vec![
                AssistantBlock::Thinking(ThinkingContent {
                    thinking: "considered it".to_string(),
                    thinking_signature: Some("signed".to_string()),
                    redacted: None,
                }),
                AssistantBlock::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: Some("redacted".to_string()),
                    redacted: Some(true),
                }),
                AssistantBlock::Text(TextContent {
                    text: "answer".to_string(),
                    text_signature: Some("msg_1".to_string()),
                }),
            ],
            StopReason::Stop,
        )
    };

    let transformed = transform(&[Message::Assistant(source.clone())], &text_only_model());

    let expected = AssistantMessage {
        content: vec![
            AssistantBlock::Text(text("considered it")),
            AssistantBlock::Text(text("answer")),
        ],
        ..source
    };
    assert_eq!(transformed, vec![Message::Assistant(expected)]);
}

#[test]
fn replay_mode_from_the_target_adapter_decides_reasoning() {
    let source = AssistantMessage {
        model: "source-model".to_string(),
        ..assistant(
            vec![
                AssistantBlock::Thinking(ThinkingContent {
                    thinking: "considered it".to_string(),
                    thinking_signature: Some("signed".to_string()),
                    redacted: None,
                }),
                tool_call("call_1", false),
            ],
            StopReason::ToolUse,
        )
    };
    let result = tool_result("call_1", vec![InputBlock::Text(text("done"))]);
    let messages = vec![Message::Assistant(source.clone()), result.clone()];
    let model = text_only_model();

    let preserve = |_: &AssistantMessage, _: &ModelRef| ThinkingReplayMode::Preserve;
    let hooks = TransformHooks {
        thinking_replay_mode: Some(&preserve),
        normalize_tool_call_id: None,
    };
    assert_eq!(transform_messages(&messages, &model, &hooks), messages);

    let drop = |_: &AssistantMessage, _: &ModelRef| ThinkingReplayMode::Drop;
    let hooks = TransformHooks {
        thinking_replay_mode: Some(&drop),
        normalize_tool_call_id: None,
    };
    let dropped = AssistantMessage {
        content: vec![tool_call("call_1", false)],
        ..source
    };
    assert_eq!(
        transform_messages(&messages, &model, &hooks),
        vec![Message::Assistant(dropped), result]
    );
}

#[test]
fn unsupported_user_images_are_replaced_in_order() {
    let message = Message::User(UserMessage {
        content: UserContent::Blocks(vec![
            InputBlock::Text(text("before")),
            image("image-one", "image/png"),
            InputBlock::Text(text("after")),
            image("image-two", "image/jpeg"),
            image("image-three", "image/jpeg"),
        ]),
        timestamp: 1,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    });

    let transformed = transform(std::slice::from_ref(&message), &text_only_model());

    let placeholder = InputBlock::Text(text("(image omitted: model does not support images)"));
    let Message::User(transformed) = &transformed[0] else {
        panic!("expected a user message");
    };
    assert_eq!(
        transformed.content,
        UserContent::Blocks(vec![
            InputBlock::Text(text("before")),
            placeholder.clone(),
            InputBlock::Text(text("after")),
            placeholder,
        ])
    );

    let vision_model = ModelRef {
        input: vec![InputModality::Text, InputModality::Image],
        ..text_only_model()
    };
    assert_eq!(
        transform(std::slice::from_ref(&message), &vision_model),
        vec![message]
    );
}

#[test]
fn unsupported_tool_images_are_replaced_and_empty_images_removed() {
    let message = tool_result(
        "call_1",
        vec![
            InputBlock::Text(text("listing")),
            image("image-one", "image/png"),
            image("", "image/png"),
            image("image-two", "image/jpeg"),
            InputBlock::Text(text("metadata")),
            image("image-three", "image/webp"),
        ],
    );

    let transformed = transform(&[message], &text_only_model());

    let placeholder = InputBlock::Text(text("(tool image omitted: model does not support images)"));
    let Message::ToolResult(transformed) = &transformed[0] else {
        panic!("expected a tool result");
    };
    assert_eq!(
        transformed.content,
        vec![
            InputBlock::Text(text("listing")),
            placeholder.clone(),
            InputBlock::Text(text("metadata")),
            placeholder,
        ]
    );
}

#[test]
fn padded_ids_pair_without_a_synthesized_error() {
    for (is_async, call_id, result_id) in [
        (false, " call_1 ", "call_1"),
        (false, "call_1", " call_1 "),
        (true, " call_1 ", "call_1"),
        (true, "call_1", " call_1 "),
    ] {
        let call = AssistantMessage {
            // An asynchronous call from another model has its result moved next to it.
            model: if is_async {
                "source-model".to_string()
            } else {
                text_only_model().id
            },
            ..assistant(vec![tool_call(call_id, is_async)], StopReason::ToolUse)
        };
        let mut messages = vec![Message::Assistant(call.clone())];
        if is_async {
            messages.push(Message::Assistant(AssistantMessage {
                content: vec![AssistantBlock::Text(text("later answer"))],
                ..call
            }));
        }
        messages.push(tool_result(
            result_id,
            vec![InputBlock::Text(text("actual result"))],
        ));
        let original = messages.clone();

        let transformed = transform(&messages, &text_only_model());

        let roles: Vec<&str> = transformed
            .iter()
            .map(|message| match message {
                Message::User(_) => "user",
                Message::Assistant(_) => "assistant",
                Message::ToolResult(_) => "toolResult",
            })
            .collect();
        let mut expected_roles = vec!["assistant", "toolResult"];
        if is_async {
            expected_roles.push("assistant");
        }
        assert_eq!(roles, expected_roles);
        let Message::Assistant(first) = &transformed[0] else {
            panic!("expected the call first");
        };
        assert_eq!(first.content, vec![tool_call("call_1", false)]);
        let Message::ToolResult(paired) = &transformed[1] else {
            panic!("expected the result second");
        };
        assert_eq!(paired.tool_call_id, "call_1");
        assert!(!paired.is_error);
        assert_eq!(
            paired.content,
            vec![InputBlock::Text(text("actual result"))]
        );
        assert_eq!(messages, original);
    }
}

#[test]
fn unanswered_calls_get_an_error_result_before_the_next_user_turn() {
    let call = assistant(vec![tool_call("call_1", false)], StopReason::ToolUse);
    let next = user("never mind", 3);

    let transformed = transform(
        &[Message::Assistant(call.clone()), next.clone()],
        &text_only_model(),
    );

    assert_eq!(transformed.len(), 3);
    assert_eq!(transformed[0], Message::Assistant(call));
    let Message::ToolResult(missing) = &transformed[1] else {
        panic!("expected a synthesized result");
    };
    assert_eq!(missing.tool_call_id, "call_1");
    assert_eq!(missing.tool_name, "lookup");
    assert!(missing.is_error);
    assert_eq!(
        missing.content,
        vec![InputBlock::Text(text("No result provided"))]
    );
    assert_eq!(transformed[2], next);
}

#[test]
fn same_model_async_call_waits_for_its_late_result() {
    let call = assistant(vec![tool_call("job_1", true)], StopReason::ToolUse);
    let later = user("anything else?", 3);
    let late_result = tool_result("job_1", vec![InputBlock::Text(text("finished"))]);
    let messages = vec![Message::Assistant(call), later, late_result];

    assert_eq!(transform(&messages, &text_only_model()), messages);

    let unanswered = transform(&messages[..2], &text_only_model());
    let Some(Message::ToolResult(missing)) = unanswered.last() else {
        panic!("expected a synthesized result at the end");
    };
    assert_eq!(missing.tool_call_id, "job_1");
    assert!(missing.is_error);
}

#[test]
fn foreign_tool_call_ids_are_rewritten_with_their_results() {
    let call = AssistantMessage {
        model: "source-model".to_string(),
        ..assistant(vec![tool_call("call_1|fc_1", false)], StopReason::ToolUse)
    };
    let messages = vec![
        Message::Assistant(call),
        tool_result("call_1|fc_1", vec![InputBlock::Text(text("done"))]),
    ];
    let normalize = |id: &str, _: &ModelRef, _: &AssistantMessage| id.replace('|', "_");
    let hooks = TransformHooks {
        thinking_replay_mode: None,
        normalize_tool_call_id: Some(&normalize),
    };

    let transformed = transform_messages(&messages, &text_only_model(), &hooks);

    let Message::Assistant(rewritten) = &transformed[0] else {
        panic!("expected the call first");
    };
    assert_eq!(rewritten.content, vec![tool_call("call_1_fc_1", false)]);
    let Message::ToolResult(result) = &transformed[1] else {
        panic!("expected the result second");
    };
    assert_eq!(result.tool_call_id, "call_1_fc_1");
    assert_eq!(transformed.len(), 2);
}
