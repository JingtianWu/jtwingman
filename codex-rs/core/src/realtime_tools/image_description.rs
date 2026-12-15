//! Images in a capability's result for a voice model that takes none. Where the voice provider
//! describes images itself, each image is answered as text before the result is recorded, so
//! JT's record holds what voice heard. Where it does not, the image stays, and voice gets the
//! placeholder its view gives images it cannot take.

use std::sync::Arc;

use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_protocol::openai_models::InputModality;
use codex_protocol::protocol::RealtimeFunctionCall;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;
use codex_voice::VoiceSession;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::context::VoiceTarget;
use crate::session::session::Session;

/// The question when the call asks none and the user's words are not known.
const GENERAL_QUESTION: &str = "Describe the main visible contents of the current snapshot. Do not guess small or illegible details.";
const MAX_QUESTION_CHARS: usize = 4_096;
/// The most characters one description hands voice.
const MAX_EVIDENCE_CHARS: usize = 16_000;
const NOT_CONFIRMED: &str = "No visual contents were confirmed.";
const CANCELLED: &str = "Snapshot analysis cancelled.";

/// Describes the images in `result` through `voice` when its model takes none and its provider
/// can describe them; otherwise leaves `result` as it is.
pub(super) async fn describe_for_voice(
    session: &Session,
    voice: Option<Arc<dyn VoiceSession>>,
    target: &VoiceTarget,
    item: &RealtimeFunctionCall,
    result: &mut NewEntry,
    cancellation: &CancellationToken,
) {
    let Some(voice) = voice.filter(|voice| {
        voice.capabilities().supports_image_description
            && !target.input_modalities.contains(&InputModality::Image)
    }) else {
        return;
    };
    let EntryBody::ToolResult(entry) = &mut result.body else {
        return;
    };
    let ToolOutput::Blocks(blocks) = &mut entry.output else {
        return;
    };
    if !blocks
        .iter()
        .any(|block| matches!(block, ToolOutputBlock::Image { .. }))
    {
        return;
    }
    let question = question(session, item).await;
    let mut failed = false;
    for block in blocks.iter_mut() {
        let ToolOutputBlock::Image { url, .. } = block else {
            continue;
        };
        let described = tokio::select! {
            described = voice.describe_image(url.clone(), question.clone()) => {
                described.map_err(|err| format!("{} {NOT_CONFIRMED}", err.message))
            }
            () = cancellation.cancelled() => Err(CANCELLED.to_string()),
        };
        failed |= described.is_err();
        *block = ToolOutputBlock::Text {
            text: evidence(&question, described),
        };
    }
    if failed {
        entry.success = Some(false);
    }
}

/// What the description answers: the call's own question, else the user's words that led to
/// the call, else a general description.
async fn question(session: &Session, item: &RealtimeFunctionCall) -> String {
    let asked = serde_json::from_str::<Value>(&item.arguments)
        .ok()
        .and_then(|arguments| {
            arguments["question"]
                .as_str()
                .map(str::trim)
                .map(String::from)
        })
        .filter(|question| !question.is_empty());
    let question = match asked {
        Some(question) => question,
        None if session
            .wait_for_user_speech_transcripts(super::USER_SPEECH_TRANSCRIPT_WAIT)
            .await =>
        {
            let history = session.clone_history().await;
            history
                .entries()
                .iter()
                .rev()
                .find_map(|entry| match &entry.body {
                    EntryBody::Message(message) if message.role == MessageRole::User => Some(
                        message
                            .content
                            .iter()
                            .filter_map(|part| match part {
                                EntryContent::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                            .trim()
                            .to_string(),
                    ),
                    _ => None,
                })
                .filter(|words| !words.is_empty())
                .unwrap_or_else(|| GENERAL_QUESTION.to_string())
        }
        None => GENERAL_QUESTION.to_string(),
    };
    question.chars().take(MAX_QUESTION_CHARS).collect()
}

/// A description as voice gets it, as untrusted data: the question, the answer and whether it
/// failed, the answer shortened until the whole fits.
fn evidence(question: &str, described: Result<String, String>) -> String {
    let (answer, failed) = match described {
        Ok(answer) => (answer, false),
        Err(reason) => (reason, true),
    };
    let length = answer.chars().count();
    let mut kept = length;
    loop {
        let mut payload = json!({
            "query": question,
            "answer": answer.chars().take(kept).collect::<String>(),
            "status": if failed { "failed" } else { "completed" },
        });
        if kept < length {
            payload["truncated"] = json!(true);
        }
        if failed {
            payload["failed"] = json!(true);
        }
        let text = payload.to_string();
        if kept == 0 || text.chars().count() <= MAX_EVIDENCE_CHARS {
            return codex_attachments::untrusted::wrap(&text);
        }
        kept = kept * 3 / 4;
    }
}
