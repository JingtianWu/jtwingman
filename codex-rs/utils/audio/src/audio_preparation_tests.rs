use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_history::entry::ToolResultEntry;
use pretty_assertions::assert_eq;

use super::*;

const PROCESSING_FAILED: &str = "audio content omitted because it could not be processed";

fn user_message(content: Vec<EntryContent>) -> NewEntry {
    NewEntry::new(EntryBody::Message(MessageEntry {
        role: MessageRole::User,
        content,
        phase: None,
        signature: None,
    }))
}

fn audio(url: &str) -> EntryContent {
    EntryContent::Audio {
        url: url.to_string(),
    }
}

fn text(text: &str) -> EntryContent {
    EntryContent::Text {
        text: text.to_string(),
    }
}

#[test]
fn preparation_canonicalizes_data_urls_and_rejects_remote_urls() {
    let mut entries = vec![user_message(vec![
        audio("data:audio/x-wav;base64,YXVkaW8="),
        audio("data:audio/ogg;base64,YXVkaW8="),
        audio("https://example.com/audio.mp3"),
    ])];

    prepare_entries(&mut entries);

    assert_eq!(
        entries,
        vec![user_message(vec![
            audio("data:audio/wav;base64,YXVkaW8="),
            audio("data:audio/ogg;base64,YXVkaW8="),
            text(PROCESSING_FAILED),
        ])]
    );
}

#[test]
fn preparation_replaces_invalid_message_audio_with_placeholders() {
    let mut entries = vec![user_message(vec![
        audio("data:audio/wav;base64,%%%"),
        audio("data:audio/flac;base64,YXVkaW8="),
    ])];

    prepare_entries(&mut entries);

    assert_eq!(
        entries,
        vec![user_message(vec![
            text(PROCESSING_FAILED),
            text(
                "audio content omitted because its format is not supported; use wav, mp3, m4a, webm, or ogg"
            ),
        ])]
    );
}

#[test]
fn preparation_replaces_only_failed_tool_audio_and_preserves_metadata() {
    let result = |blocks| {
        NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some("call-1".to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Blocks(blocks),
            success: Some(true),
        }))
    };
    let mut entries = vec![result(vec![
        ToolOutputBlock::Text {
            text: "before".to_string(),
        },
        ToolOutputBlock::Audio {
            url: "data:audio/wav;base64,YXVkaW8=".to_string(),
        },
        ToolOutputBlock::Audio {
            url: "data:audio/wav,not-base64".to_string(),
        },
    ])];

    prepare_entries(&mut entries);

    assert_eq!(
        entries,
        vec![result(vec![
            ToolOutputBlock::Text {
                text: "before".to_string(),
            },
            ToolOutputBlock::Audio {
                url: "data:audio/wav;base64,YXVkaW8=".to_string(),
            },
            ToolOutputBlock::Text {
                text: PROCESSING_FAILED.to_string(),
            },
        ])]
    );
}

#[test]
fn preparation_errors_map_to_expected_placeholders() {
    let cases = [
        (
            AudioPreparationError::InvalidDataUrl {
                reason: "details remain in logs",
            },
            "audio content omitted because it could not be processed",
        ),
        (
            AudioPreparationError::UnsupportedFormat,
            "audio content omitted because its format is not supported; use wav, mp3, m4a, webm, or ogg",
        ),
        (
            AudioPreparationError::AudioTooLarge { size: usize::MAX },
            "audio content omitted because it exceeded the supported size limit; use a smaller audio file",
        ),
    ];

    for (error, expected) in cases {
        assert_eq!(error.placeholder(), expected);
    }
}
