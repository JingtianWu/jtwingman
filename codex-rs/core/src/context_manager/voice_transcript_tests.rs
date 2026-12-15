use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolResultEntry;
use pretty_assertions::assert_eq;

use super::*;
use crate::context_manager::ContextManager;

fn origin(runtime: EntryRuntime) -> EntryOrigin {
    EntryOrigin {
        runtime,
        provider: "openai".to_string(),
        api: "openai-responses".to_string(),
        model: "model".to_string(),
        base_url_hash: None,
        session_hash: None,
    }
}

fn entry(runtime: EntryRuntime, body: EntryBody) -> ConversationEntry {
    ConversationEntry {
        id: None,
        origin: origin(runtime),
        metadata: None,
        harness: None,
        body,
    }
}

fn message(
    runtime: EntryRuntime,
    role: MessageRole,
    content: Vec<EntryContent>,
) -> ConversationEntry {
    entry(
        runtime,
        EntryBody::Message(MessageEntry {
            role,
            content,
            phase: None,
            signature: None,
        }),
    )
}

fn text(runtime: EntryRuntime, role: MessageRole, text: &str) -> ConversationEntry {
    message(
        runtime,
        role,
        vec![EntryContent::Text {
            text: text.to_string(),
        }],
    )
}

fn hand_over(runtime: EntryRuntime) -> [ConversationEntry; 2] {
    [
        entry(
            runtime,
            EntryBody::ToolCall(ToolCallEntry {
                kind: ToolKind::Function,
                call_id: Some("call_1".to_string()),
                name: codex_voice::THINK_DEEPER_TOOL_NAME.to_string(),
                namespace: None,
                arguments: "{}".to_string(),
                encrypted_arguments: None,
                thought_signature: None,
            }),
        ),
        entry(
            runtime,
            EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some("call_1".to_string()),
                name: Some(codex_voice::THINK_DEEPER_TOOL_NAME.to_string()),
                namespace: None,
                output: ToolOutput::Text("Handed over.".to_string()),
                success: Some(true),
            }),
        ),
    ]
}

/// Each entry as reasoning reads it: its role and text.
fn read(entries: &[ConversationEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match &entry.body {
            EntryBody::Message(message) => format!(
                "{:?} {}",
                message.role,
                message
                    .content
                    .iter()
                    .map(|content| match content {
                        EntryContent::Text { text } => text.clone(),
                        EntryContent::Image { url, .. } => format!("[image {url}]"),
                        EntryContent::Audio { .. } => "[audio]".to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            ),
            other => format!("{other:?}").chars().take(30).collect(),
        })
        .collect()
}

/// The hand-over fragment: what is handed over now, if anything, and the transcript.
fn delegation(input: Option<&str>, transcript: &str) -> String {
    let input = input
        .map(|input| format!("  <input>{input}</input>\n"))
        .unwrap_or_default();
    format!(
        "User <realtime_delegation>\n{input}  <transcript_delta>{transcript}</transcript_delta>\n</realtime_delegation>"
    )
}

#[test]
fn voice_turns_reach_reasoning_as_one_labelled_transcript() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![
        text(voice, MessageRole::User, "What's on my calendar?"),
        text(voice, MessageRole::Assistant, "Let me check."),
        text(
            voice,
            MessageRole::User,
            "And the weather <today> & tomorrow",
        ),
    ];
    entries.extend(hand_over(voice));
    entries.push(text(
        EntryRuntime::Reasoning,
        MessageRole::Assistant,
        "Two meetings.",
    ));
    entries.push(text(
        voice,
        MessageRole::Assistant,
        "You have two meetings.",
    ));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    assert_eq!(
        read(&entries),
        vec![
            delegation(
                Some("And the weather &lt;today&gt; &amp; tomorrow"),
                "user: What's on my calendar?\nJT: Let me check.\nuser: And the weather &lt;today&gt; &amp; tomorrow"
            ),
            "Assistant Two meetings.".to_string(),
            delegation(None, "JT: You have two meetings."),
        ]
    );
}

#[test]
fn attachments_stay_and_voice_internals_go() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![
        entry(
            voice,
            EntryBody::Context(codex_history::entry::ContextEntry {
                content: vec![EntryContent::Text {
                    text: "Speak briefly.".to_string(),
                }],
            }),
        ),
        message(
            voice,
            MessageRole::User,
            vec![
                EntryContent::Text {
                    text: "What is this?".to_string(),
                },
                EntryContent::Image {
                    url: "data:image/png;base64,AA".to_string(),
                    detail: None,
                },
            ],
        ),
    ];
    entries.extend(hand_over(voice));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    assert_eq!(
        read(&entries),
        vec![format!(
            "{}|[image data:image/png;base64,AA]",
            delegation(Some("What is this?"), "user: What is this?")
        )]
    );
}

#[test]
fn voice_and_stored_entries_are_unchanged() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![text(voice, MessageRole::User, "Hello")];
    entries.extend(hand_over(voice));
    let stored = entries.clone();
    let mut for_voice = entries.clone();
    project_voice_for(&mut for_voice, &origin(voice));
    let mut history = ContextManager::new();
    history.record_entries(
        &entries,
        codex_utils_output_truncation::TruncationPolicy::Tokens(10_000),
    );
    let prompt = history
        .clone()
        .for_prompt(&[], &origin(EntryRuntime::Reasoning));
    assert_eq!(
        (for_voice, history.entries().to_vec(), read(&prompt)),
        (
            stored.clone(),
            stored,
            vec![delegation(Some("Hello"), "user: Hello")]
        )
    );
}

#[test]
fn a_long_request_keeps_its_start_as_input_and_a_long_transcript_its_end() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![text(
        voice,
        MessageRole::User,
        &format!("first {}", "a".repeat(5000)),
    )];
    entries.extend(hand_over(voice));
    entries.push(text(voice, MessageRole::Assistant, "last words"));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    let [entry] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    let EntryBody::Message(message) = &entry.body else {
        panic!("{entry:?}");
    };
    let EntryContent::Text { text } = &message.content[0] else {
        panic!("{message:?}");
    };
    let input = &text[text.find("<input>").unwrap_or(0)..text.find("</input>").unwrap_or(0)];
    let delta = &text[text.find("<transcript_delta>").unwrap_or(0)
        ..text.find("</transcript_delta>").unwrap_or(0)];
    assert_eq!(
        (
            input.starts_with("<input>first"),
            input.ends_with('…'),
            delta.ends_with("JT: last words"),
            delta.starts_with("<transcript_delta>…"),
        ),
        (true, true, true, true)
    );
}

#[test]
fn the_input_is_what_the_user_asked_just_before_each_hand_over() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![
        text(voice, MessageRole::User, "Hi there"),
        text(voice, MessageRole::Assistant, "Hi! What can I do?"),
        text(voice, MessageRole::User, "Play chess with me"),
        text(voice, MessageRole::User, "on chess.com"),
    ];
    entries.extend(hand_over(voice));
    entries.push(text(voice, MessageRole::Assistant, "Setting it up."));
    entries.push(text(voice, MessageRole::User, "I'll play white"));
    entries.extend(hand_over(voice));
    // Said after the last hand-over: transcript, not yet handed over.
    entries.push(text(voice, MessageRole::User, "Thanks"));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    assert_eq!(
        read(&entries),
        vec![delegation(
            Some("Play chess with me\non chess.com\nI'll play white"),
            "user: Hi there\nJT: Hi! What can I do?\nuser: Play chess with me\nuser: on chess.com\nJT: Setting it up.\nuser: I'll play white\nuser: Thanks"
        )]
    );
}

#[test]
fn speaking_before_handing_over_preserves_the_users_request() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![
        text(voice, MessageRole::User, "Find a train to Boston."),
        text(voice, MessageRole::Assistant, "Let me check."),
    ];
    entries.extend(hand_over(voice));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    assert_eq!(
        read(&entries),
        vec![delegation(
            Some("Find a train to Boston."),
            "user: Find a train to Boston.\nJT: Let me check."
        )]
    );
}

#[test]
fn a_failed_hand_over_does_not_mark_an_older_request_as_handed_over() {
    let voice = EntryRuntime::Voice;
    let mut entries = vec![text(voice, MessageRole::User, "An older request.")];
    let [call, mut result] = hand_over(voice);
    let EntryBody::ToolResult(result_body) = &mut result.body else {
        panic!("expected a tool result");
    };
    result_body.success = Some(false);
    result_body.output = ToolOutput::Text("Speech is still being transcribed.".to_string());
    entries.extend([call, result]);
    entries.push(text(voice, MessageRole::Assistant, "One moment."));
    entries.push(text(voice, MessageRole::User, "Find a train to Boston."));
    entries.extend(hand_over(voice));
    project_voice_for(&mut entries, &origin(EntryRuntime::Reasoning));
    assert_eq!(
        read(&entries),
        vec![delegation(
            Some("Find a train to Boston."),
            "user: An older request.\nJT: One moment.\nuser: Find a train to Boston."
        )]
    );
}

/// A document the user attached to a typed message reaches reasoning whole and inside its
/// untrusted-content boundary, as its own part of the input: neither cut into the hand-over's
/// request nor pushing earlier talk out of the transcript (only the voice model gets a shortened
/// version).
#[test]
fn an_attached_document_reaches_reasoning_whole_beside_the_talk() {
    let voice = EntryRuntime::Voice;
    let body = "The quarterly figures. ".repeat(1_500);
    let document = format!(
        "<file name=\"report.txt\" path=\"/files/report.txt\">\n<<<EXTERNAL_UNTRUSTED_CONTENT>>>\n\
         {body}\n<<<END_EXTERNAL_UNTRUSTED_CONTENT>>>\n</file>"
    );
    let mut typed = message(
        voice,
        MessageRole::User,
        vec![
            EntryContent::Text {
                text: "Summarise this.".to_string(),
            },
            EntryContent::Text {
                text: document.clone(),
            },
        ],
    );
    typed.metadata = Some(codex_history::entry::ItemMetadata {
        content_item_kinds: Some(vec![
            codex_protocol::models::ContentItemKind("user.input".to_string()),
            codex_protocol::models::ContentItemKind(
                codex_attachments::ATTACHMENT_CONTENT_KIND.to_string(),
            ),
        ]),
        ..Default::default()
    });
    let mut entries = vec![
        text(voice, MessageRole::User, "Good morning."),
        text(
            voice,
            MessageRole::Assistant,
            "Good morning! What can I do?",
        ),
        typed,
    ];
    entries.extend(hand_over(voice));
    let mut history = ContextManager::new();
    history.record_entries(
        &entries,
        codex_utils_output_truncation::TruncationPolicy::Tokens(100_000),
    );
    let prompt = history.for_prompt(&[], &origin(EntryRuntime::Reasoning));

    assert_eq!(
        read(&prompt),
        vec![format!(
            "{}|{document}",
            delegation(
                Some("Summarise this."),
                "user: Good morning.\nJT: Good morning! What can I do?\nuser: Summarise this."
            )
        )]
    );
}

#[test]
fn an_attachment_only_turn_does_not_hand_over_an_answered_request() {
    let voice = EntryRuntime::Voice;
    let document = "<file name=\"report.txt\">\n<<<EXTERNAL_UNTRUSTED_CONTENT>>>\nQuarterly figures\n<<<END_EXTERNAL_UNTRUSTED_CONTENT>>>\n</file>";
    let mut attached = message(
        voice,
        MessageRole::User,
        vec![EntryContent::Text {
            text: document.to_string(),
        }],
    );
    attached.metadata = Some(codex_history::entry::ItemMetadata {
        content_item_kinds: Some(vec![codex_protocol::models::ContentItemKind(
            codex_attachments::ATTACHMENT_CONTENT_KIND.to_string(),
        )]),
        ..Default::default()
    });
    let mut entries = vec![
        text(voice, MessageRole::User, "What is two plus two?"),
        text(voice, MessageRole::Assistant, "Four."),
        attached,
    ];
    entries.extend(hand_over(voice));
    let mut history = ContextManager::new();
    history.record_entries(
        &entries,
        codex_utils_output_truncation::TruncationPolicy::Tokens(10_000),
    );
    let prompt = history.for_prompt(&[], &origin(EntryRuntime::Reasoning));

    assert_eq!(
        read(&prompt),
        vec![format!(
            "{}|{document}",
            delegation(None, "user: What is two plus two?\nJT: Four.")
        )]
    );
}
