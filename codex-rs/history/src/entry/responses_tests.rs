use codex_protocol::AgentPath;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::ExecutedToolCall;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ImageDetail;
use codex_protocol::models::LocalShellAction;
use codex_protocol::models::LocalShellExecAction;
use codex_protocol::models::LocalShellStatus;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::WebSearchAction;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::CodexHarnessMetadata;
use crate::entry::EntryRuntime;

fn origin() -> EntryOrigin {
    EntryOrigin {
        runtime: EntryRuntime::Reasoning,
        provider: "openai".to_string(),
        api: "openai-responses".to_string(),
        model: "gpt-6-astra".to_string(),
        base_url_hash: None,
        session_hash: None,
    }
}

fn id(value: &str) -> Option<ResponseItemId> {
    Some(ResponseItemId::from_server(value.to_string()))
}

/// Every passthrough field set, including those that are written but never read back.
fn passthrough() -> Option<InternalChatMessageMetadataPassthrough> {
    Some(InternalChatMessageMetadataPassthrough {
        turn_id: Some("turn_1".to_string()),
        create_time: Some(serde_json::Number::from_f64(1_760_000_000.25).expect("finite")),
        content_item_kinds: Some(vec![ContentItemKind("text".to_string())]),
        cell_id: Some("cell_1".to_string()),
        executed_tool_calls: Some(vec![ExecutedToolCall::new(
            "exec_command".to_string(),
            json!({ "cmd": "ls" }),
        )]),
        tool_calls_complete: Some(true),
    })
}

fn harness() -> Option<CodexHarnessMetadata> {
    Some(CodexHarnessMetadata {
        client_authored: true,
        history_truncation_token_limit: Some(4_000),
        harness_authored_configuration: true,
        compaction_model_hash: Some("hash".to_string()),
        user_input_order: Some(7),
        inherited_user_message: true,
        turn_scoped_images: false,
    })
}

fn message(role: &str, content: Vec<ContentItem>, phase: Option<MessagePhase>) -> ResponseItem {
    ResponseItem::Message {
        id: id("msg_1"),
        role: role.to_string(),
        content,
        phase,
        internal_chat_message_metadata_passthrough: passthrough(),
    }
}

fn input_text(text: &str) -> ContentItem {
    ContentItem::InputText {
        text: text.to_string(),
    }
}

fn output_text(text: &str) -> ContentItem {
    ContentItem::OutputText {
        text: text.to_string(),
    }
}

fn output(body: FunctionCallOutputBody, success: Option<bool>) -> FunctionCallOutputPayload {
    FunctionCallOutputPayload { body, success }
}

fn rich_output() -> FunctionCallOutputBody {
    FunctionCallOutputBody::ContentItems(vec![
        FunctionCallOutputContentItem::InputText {
            text: "listing".to_string(),
        },
        FunctionCallOutputContentItem::InputImage {
            image_url: "data:image/png;base64,aGk=".to_string(),
            detail: Some(ImageDetail::Original),
        },
        FunctionCallOutputContentItem::InputAudio {
            audio_url: "data:audio/wav;base64,aGk=".to_string(),
        },
        FunctionCallOutputContentItem::EncryptedContent {
            encrypted_content: "sealed-output".to_string(),
        },
    ])
}

fn carried_communication() -> String {
    let communication = InterAgentCommunication::new(
        AgentPath::root(),
        AgentPath::root().join("reviewer").expect("agent path"),
        Vec::new(),
        "review the diff".to_string(),
        /*trigger_turn*/ true,
    );
    serde_json::to_string(&communication).expect("serialize communication")
}

/// Each case is an item and the kind of entry it must become.
fn cases() -> Vec<(ResponseItem, &'static str)> {
    vec![
        (
            message(
                "user",
                vec![
                    input_text("look at this"),
                    ContentItem::InputImage {
                        image_url: "data:image/png;base64,aGk=".to_string(),
                        detail: Some(ImageDetail::High),
                    },
                    ContentItem::InputAudio {
                        audio_url: "data:audio/wav;base64,aGk=".to_string(),
                    },
                ],
                None,
            ),
            "message",
        ),
        (
            message(
                "assistant",
                vec![output_text("Here it is.")],
                Some(MessagePhase::FinalAnswer),
            ),
            "message",
        ),
        (
            message("developer", vec![input_text("<environment_context>")], None),
            "context",
        ),
        // Text kinds or roles without a neutral form stay whole as provider state.
        (
            message("system", vec![input_text("rules")], None),
            "provider",
        ),
        (
            message(
                "developer",
                vec![input_text("odd")],
                Some(MessagePhase::Commentary),
            ),
            "provider",
        ),
        (message("tool", vec![input_text("odd")], None), "provider"),
        (
            message(
                "assistant",
                vec![output_text(&carried_communication())],
                Some(MessagePhase::Commentary),
            ),
            "agent_message",
        ),
        (
            ResponseItem::AgentMessage {
                id: id("amsg_1"),
                author: "/root".to_string(),
                recipient: "/root/worker".to_string(),
                content: vec![
                    AgentMessageInputContent::InputText {
                        text: "Payload:".to_string(),
                    },
                    AgentMessageInputContent::EncryptedContent {
                        encrypted_content: "sealed".to_string(),
                    },
                ],
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "agent_message",
        ),
        (
            ResponseItem::Reasoning {
                id: id("rs_1"),
                summary: vec![
                    ReasoningItemReasoningSummary::SummaryText {
                        text: "First.".to_string(),
                    },
                    ReasoningItemReasoningSummary::SummaryText {
                        text: "Then.".to_string(),
                    },
                ],
                content: Some(vec![
                    ReasoningItemContent::ReasoningText {
                        text: "raw".to_string(),
                    },
                    ReasoningItemContent::Text {
                        text: "plain".to_string(),
                    },
                ]),
                encrypted_content: Some("sealed-reasoning".to_string()),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "thinking",
        ),
        (
            ResponseItem::Reasoning {
                id: None,
                summary: Vec::new(),
                content: None,
                encrypted_content: None,
                internal_chat_message_metadata_passthrough: None,
            },
            "thinking",
        ),
        (
            ResponseItem::LocalShellCall {
                id: id("lsh_1"),
                call_id: Some("call_shell".to_string()),
                status: LocalShellStatus::InProgress,
                action: LocalShellAction::Exec(LocalShellExecAction {
                    command: vec!["ls".to_string(), "-la".to_string()],
                    timeout_ms: Some(1_000),
                    working_directory: Some("/tmp".to_string()),
                    env: None,
                    user: None,
                }),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "provider",
        ),
        (
            ResponseItem::FunctionCall {
                id: id("fc_1"),
                name: "exec_command".to_string(),
                namespace: Some("shell".to_string()),
                arguments: "{\"cmd\": \"ls\"".to_string(),
                encrypted_function_args: Some(vec!["sealed-a".to_string(), "sealed-b".to_string()]),
                call_id: "call_1".to_string(),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_call",
        ),
        (
            ResponseItem::ToolSearchCall {
                id: id("tsc_1"),
                call_id: Some("call_search".to_string()),
                status: Some("completed".to_string()),
                execution: "client".to_string(),
                arguments: json!({ "query": "calendar", "limit": 3 }),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_call",
        ),
        (
            ResponseItem::ToolSearchCall {
                id: id("tsc_2"),
                call_id: None,
                status: None,
                execution: "server".to_string(),
                arguments: json!({ "query": "calendar" }),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "hosted_tool",
        ),
        (
            ResponseItem::FunctionCallOutput {
                id: id("fco_1"),
                call_id: Some("call_1".to_string()),
                name: Some("exec_command".to_string()),
                namespace: Some("shell".to_string()),
                output: output(FunctionCallOutputBody::Text("done".to_string()), Some(true)),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_result",
        ),
        (
            ResponseItem::FunctionCallOutput {
                id: None,
                call_id: None,
                name: None,
                namespace: None,
                output: output(rich_output(), Some(false)),
                internal_chat_message_metadata_passthrough: None,
            },
            "tool_result",
        ),
        (
            ResponseItem::CustomToolCall {
                id: id("ctc_1"),
                status: Some("completed".to_string()),
                call_id: "call_patch".to_string(),
                name: "apply_patch".to_string(),
                namespace: None,
                input: "*** Begin Patch".to_string(),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_call",
        ),
        (
            ResponseItem::CustomToolCallOutput {
                id: id("ctco_1"),
                call_id: "call_patch".to_string(),
                name: Some("apply_patch".to_string()),
                output: output(rich_output(), None),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_result",
        ),
        (
            ResponseItem::ToolSearchOutput {
                id: id("tso_1"),
                call_id: Some("call_search".to_string()),
                status: "completed".to_string(),
                execution: "client".to_string(),
                tools: vec![json!({
                    "type": "function",
                    "name": "calendar",
                    "description": "Plan events",
                    "strict": false,
                    "defer_loading": true,
                    "parameters": { "type": "object", "properties": {} },
                })],
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "tool_result",
        ),
        (
            ResponseItem::ToolSearchOutput {
                id: id("tso_2"),
                call_id: None,
                status: "completed".to_string(),
                execution: "server".to_string(),
                tools: Vec::new(),
                internal_chat_message_metadata_passthrough: None,
            },
            "hosted_tool",
        ),
        (
            ResponseItem::WebSearchCall {
                id: id("ws_1"),
                status: Some("completed".to_string()),
                action: Some(WebSearchAction::Search {
                    query: Some("weather".to_string()),
                    queries: None,
                }),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "hosted_tool",
        ),
        (
            ResponseItem::ImageGenerationCall {
                id: id("ig_1"),
                status: "completed".to_string(),
                revised_prompt: Some("A cat".to_string()),
                result: "aGk=".to_string(),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "hosted_tool",
        ),
        (
            ResponseItem::Compaction {
                id: id("cmp_1"),
                encrypted_content: "sealed-window".to_string(),
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "compaction",
        ),
        (
            ResponseItem::ContextCompaction {
                id: id("ctx_1"),
                encrypted_content: None,
                internal_chat_message_metadata_passthrough: passthrough(),
            },
            "compaction",
        ),
        (
            ResponseItem::ConfigurationUpdate {
                reasoning: ConfigurationReasoning {
                    effort: ReasoningEffort::High,
                },
            },
            "configuration",
        ),
        (
            ResponseItem::AdditionalTools {
                id: id("at_1"),
                role: "developer".to_string(),
                tools: vec![json!({ "type": "function", "name": "calendar" })],
            },
            "provider",
        ),
    ]
}

fn body_kind(entry: &ConversationEntry) -> String {
    let body = serde_json::to_value(&entry.body).expect("serialize body");
    body["type"].as_str().expect("body type").to_string()
}

fn envelope(item: ResponseItem) -> ResponseItemEnvelope {
    ResponseItemEnvelope {
        item,
        metadata: harness(),
    }
}

fn to_entry(item: ResponseItem) -> ConversationEntry {
    ConversationEntry::from_response_item(envelope(item), origin())
        .expect("convert item")
        .expect("item has an entry")
}

#[test]
fn every_item_converts_to_its_entry_kind_and_back_unchanged() {
    for (item, kind) in cases() {
        let entry = to_entry(item.clone());
        assert_eq!(body_kind(&entry), kind, "kind of {item:?}");
        assert_eq!(entry.origin, origin());
        assert_eq!(entry.into_response_item(), Ok(envelope(item)));
    }
}

#[test]
fn other_items_have_no_entry() {
    assert_eq!(
        ConversationEntry::from_response_item(envelope(ResponseItem::Other), origin()),
        Ok(None)
    );
}

/// Storing an entry keeps exactly what storing its item keeps today.
#[test]
fn stored_entries_read_back_as_stored_items_do() {
    for (item, _) in cases() {
        let stored_item: ResponseItem =
            serde_json::from_str(&serde_json::to_string(&item).expect("store item"))
                .expect("read item");
        let entry = to_entry(item);
        let stored_entry: ConversationEntry =
            serde_json::from_str(&serde_json::to_string(&entry).expect("store entry"))
                .expect("read entry");
        let read_back = stored_entry
            .into_response_item()
            .map(|envelope| envelope.item);

        assert_eq!(read_back, Ok(stored_item));
    }
}

#[test]
fn hosted_tools_keep_a_summary_in_words() {
    let summaries: Vec<Option<String>> = cases()
        .into_iter()
        .map(|(item, _)| to_entry(item))
        .filter_map(|entry| match entry.body {
            EntryBody::HostedTool(hosted) => Some(hosted.summary),
            _ => None,
        })
        .collect();

    assert_eq!(
        summaries,
        vec![
            None,
            None,
            Some("weather".to_string()),
            Some("A cat".to_string())
        ]
    );
}

#[test]
fn provider_state_of_another_kind_is_refused() {
    let mut entry = to_entry(ResponseItem::Compaction {
        id: None,
        encrypted_content: "sealed".to_string(),
        internal_chat_message_metadata_passthrough: None,
    });
    let EntryBody::Compaction(compaction) = &mut entry.body else {
        panic!("expected a compaction");
    };
    compaction.state.kind = "gemini_resumption_handle".to_string();

    assert!(entry.into_response_item().is_err());
}

fn reasoning(summary: &[&str], content: Option<Vec<ReasoningItemContent>>) -> ResponseItem {
    ResponseItem::Reasoning {
        id: id("rs_1"),
        summary: summary
            .iter()
            .map(|text| ReasoningItemReasoningSummary::SummaryText {
                text: text.to_string(),
            })
            .collect(),
        content,
        encrypted_content: Some("sealed-reasoning".to_string()),
        internal_chat_message_metadata_passthrough: None,
    }
}

#[test]
fn reasoning_is_its_text_with_the_whole_item_as_signature() {
    let item = reasoning(
        &["First.", "Then."],
        Some(vec![ReasoningItemContent::ReasoningText {
            text: "raw".to_string(),
        }]),
    );
    let entry = to_entry(item.clone());

    let mut signed = item;
    signed.set_id(None);
    assert_eq!(
        entry.body,
        EntryBody::Thinking(ThinkingEntry {
            text: "First.\n\nThen.".to_string(),
            signature: Some(ProviderState {
                kind: "response_item".to_string(),
                data: serde_json::to_string(&signed).expect("serialize item"),
            }),
            redacted: false,
        })
    );
}

#[test]
fn reasoning_without_a_summary_is_its_reasoning_text() {
    let texts = [
        reasoning(
            &[],
            Some(vec![
                ReasoningItemContent::ReasoningText {
                    text: "a".to_string(),
                },
                ReasoningItemContent::Text {
                    text: "b".to_string(),
                },
            ]),
        ),
        reasoning(&[], None),
    ]
    .into_iter()
    .map(|item| match to_entry(item).body {
        EntryBody::Thinking(thinking) => thinking.text,
        body => panic!("expected thinking, got {body:?}"),
    })
    .collect::<Vec<_>>();

    assert_eq!(texts, vec!["a\n\nb".to_string(), String::new()]);
}

#[test]
fn thinking_without_a_reasoning_item_has_no_responses_item() {
    let thinking = |signature| ConversationEntry {
        id: None,
        origin: origin(),
        metadata: None,
        harness: None,
        body: EntryBody::Thinking(ThinkingEntry {
            text: "words".to_string(),
            signature,
            redacted: false,
        }),
    };
    let message = record(&message("user", vec![input_text("hi")], None)).expect("record");

    assert!(thinking(None).into_response_item().is_err());
    assert!(thinking(Some(message)).into_response_item().is_err());
}

fn id_prefix(entry: &ConversationEntry) -> Option<&str> {
    let (prefix, _) = entry.id.as_deref()?.split_once('_')?;
    Some(prefix)
}

/// A new id has the prefix the Responses item of the entry's kind has, which a Responses
/// request keeps.
#[test]
fn new_ids_take_their_item_kinds_prefix() {
    for (mut item, _) in cases() {
        item.set_id(None);
        let mut entry = to_entry(item.clone());
        entry.assign_missing_id();
        assert_eq!(id_prefix(&entry), item.id_prefix(), "id of {item:?}");
    }
}

/// Thinking from a provider without Responses reasoning items gets an id too.
#[test]
fn thinking_without_a_reasoning_item_gets_an_id() {
    let mut entry = ConversationEntry {
        id: None,
        origin: origin(),
        metadata: None,
        harness: None,
        body: EntryBody::Thinking(ThinkingEntry {
            text: "words".to_string(),
            signature: None,
            redacted: false,
        }),
    };
    entry.assign_missing_id();
    assert_eq!(id_prefix(&entry), Some("rs"));
}

/// Stored calls are finished, and the entry keeps no status.
#[test]
fn stored_calls_go_back_completed() {
    let calls = [
        ResponseItem::CustomToolCall {
            id: None,
            status: Some("in_progress".to_string()),
            call_id: "call_patch".to_string(),
            name: "apply_patch".to_string(),
            namespace: None,
            input: "*** Begin Patch".to_string(),
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::ToolSearchCall {
            id: None,
            call_id: Some("call_search".to_string()),
            status: None,
            execution: "client".to_string(),
            arguments: json!({ "query": "calendar" }),
            internal_chat_message_metadata_passthrough: None,
        },
    ];
    for call in calls {
        let entry = to_entry(call);
        assert_eq!(
            serde_json::to_value(&entry.body).expect("body")["status"],
            json!(null)
        );
        let item = entry.into_response_item().expect("call").item;
        let status = serde_json::to_value(&item).expect("item")["status"].clone();
        assert_eq!(status, json!("completed"));
    }
}

#[test]
fn message_text_of_another_kind_is_neutral() {
    let cases = [
        (
            message("assistant", vec![input_text("odd")], None),
            message("assistant", vec![output_text("odd")], None),
        ),
        (
            message("user", vec![output_text("odd")], None),
            message("user", vec![input_text("odd")], None),
        ),
    ];
    for (item, replayed) in cases {
        let entry = to_entry(item);
        assert_eq!(body_kind(&entry), "message");
        assert_eq!(entry.into_response_item(), Ok(envelope(replayed)));
    }
    let carried = to_entry(message(
        "assistant",
        vec![input_text(&carried_communication())],
        Some(MessagePhase::Commentary),
    ));
    assert_eq!(body_kind(&carried), "agent_message");
}

#[test]
fn a_tool_search_result_keeps_the_found_tools_in_jt_descriptions() {
    let entry = to_entry(ResponseItem::ToolSearchOutput {
        id: None,
        call_id: Some("call_search".to_string()),
        status: "completed".to_string(),
        execution: "client".to_string(),
        tools: vec![json!({
            "type": "namespace",
            "name": "functions",
            "description": "",
            "tools": [{
                "type": "custom",
                "name": "apply_patch",
                "description": "Apply a patch",
                "defer_loading": true,
                "format": { "type": "grammar", "syntax": "lark", "definition": "start: \"patch\"" },
            }],
        })],
        internal_chat_message_metadata_passthrough: None,
    });

    let EntryBody::ToolResult(ToolResultEntry {
        output: ToolOutput::Text(tools),
        ..
    }) = &entry.body
    else {
        panic!("expected a tool search result: {entry:?}");
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(tools).expect("stored tools are JSON"),
        json!([{
            "type": "namespace",
            "name": "functions",
            "description": "",
            "tools": [{
                "type": "freeform",
                "name": "apply_patch",
                "description": "Apply a patch",
                "deferred": true,
                "grammar": { "syntax": "lark", "definition": "start: \"patch\"" },
            }],
        }])
    );
}
