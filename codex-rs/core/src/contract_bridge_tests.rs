use super::*;
use codex_history::entry::AgentMessageEntry;
use codex_history::entry::CarriedAgentMessage;
use codex_history::entry::CompactionEntry;
use codex_history::entry::ConfigurationEntry;
use codex_history::entry::ContextEntry;
use codex_history::entry::EntryRuntime;
use codex_history::entry::ToolResultEntry;
use codex_protocol::openai_models::ReasoningEffort;
use codex_tools::FreeformTool;
use codex_tools::FunctionTool;
use codex_tools::Grammar;
use pretty_assertions::assert_eq;

fn origin(provider: &str, api: &str, model: &str) -> EntryOrigin {
    EntryOrigin {
        runtime: EntryRuntime::Reasoning,
        provider: provider.to_string(),
        api: api.to_string(),
        model: model.to_string(),
        base_url_hash: None,
        session_hash: None,
    }
}

fn claude() -> EntryOrigin {
    origin("anthropic", "anthropic-messages", "claude-opus-5-5")
}

fn gpt() -> EntryOrigin {
    origin("openai", "openai-responses", "gpt-6-astra")
}

fn entry(origin: &EntryOrigin, body: EntryBody) -> ConversationEntry {
    NewEntry::new(body).recorded(origin.clone())
}

fn message(role: MessageRole, text: &str) -> EntryBody {
    EntryBody::Message(MessageEntry {
        role,
        content: vec![EntryContent::Text {
            text: text.to_string(),
        }],
        phase: None,
        signature: None,
    })
}

fn call(kind: ToolKind, id: &str, name: &str, arguments: &str) -> EntryBody {
    EntryBody::ToolCall(ToolCallEntry {
        kind,
        call_id: Some(id.to_string()),
        name: name.to_string(),
        namespace: None,
        arguments: arguments.to_string(),
        encrypted_arguments: None,
        thought_signature: None,
    })
}

fn result(id: &str, name: &str, output: ToolOutput, success: Option<bool>) -> EntryBody {
    EntryBody::ToolResult(ToolResultEntry {
        kind: ToolKind::Function,
        call_id: Some(id.to_string()),
        name: Some(name.to_string()),
        namespace: None,
        output,
        success,
    })
}

fn text(text: &str) -> InputBlock {
    text_block(text)
}

fn assistant_text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

fn assistant(origin: &EntryOrigin, content: Vec<AssistantBlock>, stop: StopReason) -> Message {
    Message::Assistant(AssistantMessage {
        content,
        stop_reason: stop,
        ..assistant_message(origin)
    })
}

#[test]
fn radius_text_signatures_survive_recording_and_replay() {
    let origin = origin("radius", "pi-messages", "balanced");
    let content = vec![AssistantBlock::Text(TextContent {
        text: "Answer.".to_string(),
        text_signature: Some("signed-text".to_string()),
    })];
    let reply = AssistantMessage {
        content: content.clone(),
        ..assistant_message(&origin)
    };
    let entries: Vec<_> = reply_entries(&reply, &HashSet::new())
        .into_iter()
        .map(|entry| entry.recorded(origin.clone()))
        .collect();
    let stored = serde_json::to_string(&entries).expect("serialize entries");
    let entries: Vec<ConversationEntry> = serde_json::from_str(&stored).expect("read entries");
    assert_eq!(
        contract_messages(&entries),
        vec![assistant(&origin, content, StopReason::Stop)]
    );
}

#[test]
fn groups_model_output_by_origin() {
    let entries = [
        entry(&claude(), message(MessageRole::User, "read it")),
        entry(
            &claude(),
            EntryBody::Thinking(ThinkingEntry {
                text: "plan".to_string(),
                signature: Some(ProviderState {
                    kind: THINKING_SIGNATURE.to_string(),
                    data: "sig_1".to_string(),
                }),
                redacted: false,
            }),
        ),
        entry(&claude(), message(MessageRole::Assistant, "Reading.")),
        entry(
            &claude(),
            call(ToolKind::Function, "call_1", "read", r#"{"path":"a.md"}"#),
        ),
        entry(
            &claude(),
            result(
                "call_1",
                "read",
                ToolOutput::Text("hi".to_string()),
                Some(true),
            ),
        ),
        entry(&gpt(), message(MessageRole::Assistant, "Done.")),
    ];

    assert_eq!(
        contract_messages(&entries),
        vec![
            user_message(vec![text("read it")]),
            assistant(
                &claude(),
                vec![
                    AssistantBlock::Thinking(ThinkingContent {
                        thinking: "plan".to_string(),
                        thinking_signature: Some("sig_1".to_string()),
                        redacted: None,
                    }),
                    assistant_text("Reading."),
                    AssistantBlock::ToolCall(ToolCall {
                        is_async: false,
                        id: "call_1".to_string(),
                        name: "read".to_string(),
                        arguments: Map::from_iter([("path".to_string(), json!("a.md"))]),
                        thought_signature: None,
                        execution_mode: None,
                    }),
                ],
                StopReason::ToolUse,
            ),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "call_1".to_string(),
                tool_name: "read".to_string(),
                content: vec![text("hi")],
                details: None,
                is_error: false,
                timestamp: 0,
            }),
            assistant(&gpt(), vec![assistant_text("Done.")], StopReason::Stop),
        ]
    );
}

#[test]
fn context_compaction_and_agent_messages_reach_the_model_as_user_text() {
    let entries = [
        entry(
            &claude(),
            EntryBody::Context(ContextEntry {
                content: vec![EntryContent::Text {
                    text: "<environment_context/>".to_string(),
                }],
            }),
        ),
        entry(
            &claude(),
            EntryBody::Compaction(CompactionEntry {
                summary: Some("earlier work".to_string()),
                state: ProviderState {
                    kind: "response_item".to_string(),
                    data: "{}".to_string(),
                },
            }),
        ),
        entry(
            &claude(),
            EntryBody::AgentMessage(AgentMessageEntry {
                author: "worker".to_string(),
                recipient: "main".to_string(),
                content: vec![AgentContent::Text {
                    text: "finished".to_string(),
                }],
                carried_as_message: None,
            }),
        ),
        entry(
            &claude(),
            EntryBody::AgentMessage(AgentMessageEntry {
                author: "main".to_string(),
                recipient: "worker".to_string(),
                content: Vec::new(),
                carried_as_message: Some(CarriedAgentMessage {
                    text: "go on".to_string(),
                    phase: None,
                }),
            }),
        ),
        entry(
            &claude(),
            EntryBody::Configuration(ConfigurationEntry {
                reasoning_effort: ReasoningEffort::High,
            }),
        ),
        entry(
            &claude(),
            EntryBody::Provider(ProviderState {
                kind: "response_item".to_string(),
                data: "{}".to_string(),
            }),
        ),
    ];
    assert_eq!(
        contract_messages(&entries),
        vec![
            user_message(vec![text("<environment_context/>")]),
            user_message(vec![text("earlier work")]),
            user_message(vec![text("finished")]),
            assistant(&claude(), vec![assistant_text("go on")], StopReason::Stop),
        ]
    );
}

#[test]
fn inline_images_travel_and_other_media_is_named() {
    let entries = [
        entry(
            &claude(),
            EntryBody::Message(MessageEntry {
                role: MessageRole::User,
                content: vec![
                    EntryContent::Image {
                        url: "data:image/png;base64,aW1n".to_string(),
                        detail: None,
                    },
                    EntryContent::Image {
                        url: "https://example.com/a.png".to_string(),
                        detail: None,
                    },
                    EntryContent::Audio {
                        url: "data:audio/wav;base64,AAAA".to_string(),
                    },
                ],
                phase: None,
                signature: None,
            }),
        ),
        entry(
            &claude(),
            call(ToolKind::Function, "call_1", "screenshot", "{}"),
        ),
        entry(
            &claude(),
            result(
                "call_1",
                "screenshot",
                ToolOutput::Blocks(vec![
                    ToolOutputBlock::Image {
                        url: "data:image/jpeg;base64,anBn".to_string(),
                        detail: None,
                    },
                    ToolOutputBlock::ProviderState(ProviderState {
                        kind: "response_item".to_string(),
                        data: "{}".to_string(),
                    }),
                ]),
                Some(false),
            ),
        ),
    ];
    let messages = contract_messages(&entries);
    assert_eq!(
        messages[0],
        user_message(vec![
            InputBlock::Image(ImageContent {
                data: "aW1n".to_string(),
                mime_type: "image/png".to_string(),
            }),
            text(IMAGE_NOT_INLINE_TEXT),
            text(AUDIO_OMITTED_TEXT),
        ])
    );
    let Message::ToolResult(result) = &messages[2] else {
        panic!("expected a tool result: {messages:?}");
    };
    assert_eq!(
        result.content,
        vec![InputBlock::Image(ImageContent {
            data: "anBn".to_string(),
            mime_type: "image/jpeg".to_string(),
        })]
    );
    assert!(result.is_error);
}

fn schema(value: Value) -> codex_tools::JsonSchema {
    serde_json::from_value(value).expect("schema")
}

#[test]
fn offers_function_and_freeform_tools() {
    let specs = [
        ToolSpec::Function(FunctionTool {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            strict: false,
            deferred: false,
            parameters: schema(json!({ "type": "object", "properties": {} })),
            output_schema: None,
        }),
        ToolSpec::Function(FunctionTool {
            name: "later".to_string(),
            description: "Loaded by search".to_string(),
            strict: false,
            deferred: true,
            parameters: schema(json!({ "type": "object", "properties": {} })),
            output_schema: None,
        }),
        ToolSpec::Freeform(FreeformTool {
            name: "apply_patch".to_string(),
            description: "Edit files".to_string(),
            deferred: false,
            grammar: Grammar {
                syntax: "lark".to_string(),
                definition: "start: patch".to_string(),
            },
        }),
    ];
    let contract = contract_tools(&specs);
    assert_eq!(
        contract
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "apply_patch"]
    );
    assert_eq!(
        contract.freeform,
        HashSet::from(["apply_patch".to_string()])
    );
    assert_eq!(
        contract.tools[1].parameters["properties"]["input"]["type"],
        json!("string")
    );
    assert_eq!(contract.tools[1].parameters["required"], json!(["input"]));
    assert!(contract.tools[0].parameters.is_object());
}

#[test]
fn freeform_calls_round_trip_through_their_input_string() {
    let recorded = [entry(
        &claude(),
        call(
            ToolKind::Freeform,
            "call_1",
            "apply_patch",
            "*** Begin Patch",
        ),
    )];
    let Message::Assistant(message) = &contract_messages(&recorded)[0] else {
        panic!("expected an assistant message");
    };
    assert_eq!(
        message.content,
        vec![AssistantBlock::ToolCall(ToolCall {
            is_async: false,
            id: "call_1".to_string(),
            name: "apply_patch".to_string(),
            arguments: Map::from_iter([("input".to_string(), json!("*** Begin Patch"))]),
            thought_signature: None,
            execution_mode: None,
        })]
    );

    let freeform = HashSet::from(["apply_patch".to_string()]);
    let entries = reply_entries(message, &freeform);
    assert_eq!(
        entries
            .into_iter()
            .map(|entry| entry.body)
            .collect::<Vec<_>>(),
        vec![call(
            ToolKind::Freeform,
            "call_1",
            "apply_patch",
            "*** Begin Patch"
        )]
    );
}

#[test]
fn a_reply_becomes_jt_s_entries() {
    let reply = AssistantMessage {
        content: vec![
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "plan".to_string(),
                thinking_signature: Some("sig_1".to_string()),
                redacted: None,
            }),
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "[Reasoning redacted]".to_string(),
                thinking_signature: Some("opaque".to_string()),
                redacted: Some(true),
            }),
            AssistantBlock::Thinking(ThinkingContent {
                thinking: "unsigned".to_string(),
                thinking_signature: Some(String::new()),
                redacted: None,
            }),
            assistant_text("Reading."),
            AssistantBlock::ToolCall(ToolCall {
                is_async: false,
                id: "call_1".to_string(),
                name: "read".to_string(),
                arguments: Map::from_iter([("path".to_string(), json!("a.md"))]),
                thought_signature: None,
                execution_mode: None,
            }),
        ],
        ..assistant_message(&claude())
    };
    let signed = |data: &str| {
        Some(ProviderState {
            kind: THINKING_SIGNATURE.to_string(),
            data: data.to_string(),
        })
    };
    assert_eq!(
        reply_entries(&reply, &HashSet::new())
            .into_iter()
            .map(|entry| entry.body)
            .collect::<Vec<_>>(),
        vec![
            EntryBody::Thinking(ThinkingEntry {
                text: "plan".to_string(),
                signature: signed("sig_1"),
                redacted: false,
            }),
            EntryBody::Thinking(ThinkingEntry {
                text: "[Reasoning redacted]".to_string(),
                signature: signed("opaque"),
                redacted: true,
            }),
            EntryBody::Thinking(ThinkingEntry {
                text: "unsigned".to_string(),
                signature: None,
                redacted: false,
            }),
            message(MessageRole::Assistant, "Reading."),
            call(ToolKind::Function, "call_1", "read", r#"{"path":"a.md"}"#),
        ]
    );
}

#[test]
fn measures_a_namespace_by_the_tools_a_contract_model_receives() {
    let function = FunctionTool {
        name: "lookup".to_string(),
        description: "Look a thing up".to_string(),
        strict: false,
        deferred: false,
        parameters: schema(json!({ "type": "object", "properties": {} })),
        output_schema: None,
    };
    let namespace = ToolSpec::Namespace(codex_tools::ToolNamespace {
        name: "mcp__docs".to_string(),
        description: "Docs server".to_string(),
        tools: vec![NamespaceTool::Function(function.clone())],
    });
    let expected = serde_json::to_vec(&contract_tools(&[ToolSpec::Function(function)]).tools[0])
        .expect("tool json")
        .len();
    assert_eq!(
        contract_tool_spec_bytes(&namespace).expect("bytes"),
        expected
    );
    assert!(expected > 0);
}
