use super::wire;
use crate::context::ContextualUserFragment;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::tools::context::ToolPayload;
use crate::tools::router::ToolCall;
use codex_history::entry::ContextEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::openai_models::InputModality;
use codex_protocol::protocol::RealtimeFunctionCall;
use codex_tools::ToolName;
use codex_tools::code_mode_name_for_tool_name;
use serde_json::json;

/// The voice model JT's entries go to, and the inputs it takes.
#[derive(Clone, Debug)]
pub(crate) struct VoiceTarget {
    pub(crate) origin: EntryOrigin,
    pub(crate) input_modalities: Vec<InputModality>,
}

pub(super) async fn instructions(session: &Session, step: &StepContext) -> CodexResult<String> {
    let state = session.build_world_state_for_step(step).await?;
    let mut fragments = state
        .render_realtime()
        .into_iter()
        .map(|fragment| fragment.render())
        .collect::<Vec<_>>();
    if let Some(instructions) = &step.turn.developer_instructions {
        fragments.push(instructions.clone());
    }
    let history = session.clone_history().await;
    let requests = session
        .reasoning_delegation
        .interrupted_requests(history.retained_context().pending_reasoning_requests());
    if !requests.is_empty() {
        fragments.push(crate::context::PendingReasoning(requests).render());
    }
    Ok(fragments.join("\n\n"))
}

/// Records a voice tool call. The voice item's id stays as its id: live compaction matches
/// history to voice items by it. Requests to the Responses API leave it out.
pub(super) fn call_record(item: &RealtimeFunctionCall, call: &ToolCall) -> NewEntry {
    let (kind, name, namespace, arguments) = match &call.payload {
        ToolPayload::Function { arguments } => (
            ToolKind::Function,
            call.tool_name.name.clone(),
            call.tool_name.namespace.clone(),
            arguments.clone(),
        ),
        ToolPayload::Freeform { input } => (
            ToolKind::Freeform,
            call.tool_name.name.clone(),
            call.tool_name.namespace.clone(),
            input.clone(),
        ),
        ToolPayload::ToolSearch { arguments } => (
            ToolKind::Search,
            call.tool_name.name.clone(),
            None,
            json!(arguments).to_string(),
        ),
    };
    let entry = ToolCallEntry {
        kind,
        call_id: Some(call.call_id.clone()),
        name,
        namespace,
        arguments,
        encrypted_arguments: None,
        thought_signature: None,
    };
    NewEntry {
        id: (!item.item_id.is_empty()).then(|| item.item_id.clone()),
        ..NewEntry::new(EntryBody::ToolCall(entry))
    }
}

pub(super) fn function_call_record(item: &RealtimeFunctionCall) -> NewEntry {
    call_record(
        item,
        &ToolCall {
            tool_name: ToolName::plain(&item.name),
            call_id: item.call_id.clone(),
            payload: ToolPayload::Function {
                arguments: item.arguments.clone(),
            },
        },
    )
}

pub(super) fn text_record(params: &codex_protocol::protocol::ConversationTextParams) -> NewEntry {
    use codex_protocol::protocol::ConversationTextRole;
    let content = vec![EntryContent::Text {
        text: params.text.clone(),
    }];
    NewEntry::new(match params.role {
        ConversationTextRole::User => EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            phase: None,
            signature: None,
        }),
        ConversationTextRole::Developer => EntryBody::Context(ContextEntry { content }),
        ConversationTextRole::Assistant => EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content,
            phase: None,
            signature: None,
        }),
    })
}

pub(crate) async fn history(
    session: &Session,
    excluded: &std::collections::HashSet<String>,
    target: &VoiceTarget,
) -> Vec<ConversationEntry> {
    session.sync_realtime_context().await;
    let view = session
        .clone_voice_view()
        .await
        .into_iter()
        .filter(|entry| entry.id.as_deref().is_none_or(|id| !excluded.contains(id)))
        .collect::<Vec<_>>();
    select_history(
        &view,
        crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET,
        target,
    )
}

fn select_history(
    recorded: &[ConversationEntry],
    budget: usize,
    target: &VoiceTarget,
) -> Vec<ConversationEntry> {
    let entries = recorded
        .iter()
        .map(|entry| {
            said_or_typed(entry)
                .then(|| voice_entry(entry, target))
                .flatten()
        })
        .collect::<Vec<_>>();
    // Costs are those of what the voice model is sent, not of the whole record.
    let cost = |index: usize| {
        entries[index].as_ref().map_or(0, |entry| {
            crate::context_manager::estimate_entry_token_count(entry).max(0) as usize
        })
    };
    let mut selected = std::collections::BTreeSet::new();
    let mut remaining = budget;
    if let Some(index) = entries
        .iter()
        .position(|entry| entry.as_ref().is_some_and(is_summary))
    {
        let cost = cost(index);
        if cost <= remaining {
            remaining -= cost;
            selected.insert(index);
        }
    }
    // The most recent items that fit, without gaps; the message at the limit keeps the start and
    // end of its text.
    let mut cut = None;
    for index in (0..recorded.len()).rev() {
        let Some(entry) = &entries[index] else {
            continue;
        };
        if selected.contains(&index) {
            continue;
        }
        let cost = cost(index);
        if cost > remaining {
            if let Some(entry) = truncated_message(entry, remaining) {
                selected.insert(index);
                cut = Some((index, entry));
            }
            break;
        }
        remaining -= cost;
        selected.insert(index);
    }
    selected
        .into_iter()
        .filter_map(|index| match &cut {
            Some((cut_index, entry)) if *cut_index == index => Some(entry.clone()),
            _ => entries[index].clone(),
        })
        .collect()
}

/// What a new connection replays: the summary of earlier context, what the user said or typed,
/// and what JT said. Tool calls, their results and other context are left out, as no new
/// session can take a call it never made.
fn said_or_typed(entry: &ConversationEntry) -> bool {
    match &entry.body {
        EntryBody::Compaction(_) => true,
        EntryBody::Message(message) => match message.role {
            MessageRole::Assistant => true,
            MessageRole::User => {
                is_summary(entry)
                    || matches!(
                        crate::event_mapping::parse_entry_turn_item(entry),
                        Some(codex_protocol::items::TurnItem::UserMessage(_))
                    )
            }
        },
        EntryBody::Context(_) => is_summary(entry),
        _ => false,
    }
}

/// Whether `entry` summarises earlier context: a compaction's summary or voice's own.
fn is_summary(entry: &ConversationEntry) -> bool {
    matches!(entry.body, EntryBody::Message(_) | EntryBody::Context(_))
        && entry
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.content_item_kinds.as_ref())
            .is_some_and(|kinds| kinds.iter().any(|kind| kind.0 == "compaction.summary"))
}

/// A message's text cut to `budget` tokens; other content is left out.
fn truncated_message(entry: &ConversationEntry, budget: usize) -> Option<ConversationEntry> {
    let content = match &entry.body {
        EntryBody::Message(message) => &message.content,
        EntryBody::Context(context) => &context.content,
        _ => return None,
    };
    if budget == 0 {
        return None;
    }
    let text = content
        .iter()
        .filter_map(|block| match block {
            EntryContent::Text { text } => Some(text.as_str()),
            EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
        })
        .collect::<Vec<_>>();
    if text.is_empty() {
        return None;
    }
    let truncated = vec![EntryContent::Text {
        text: codex_utils_output_truncation::truncate_text(
            &text.join("\n\n"),
            codex_utils_output_truncation::TruncationPolicy::Tokens(budget),
        ),
    }];
    let mut entry = entry.clone();
    match &mut entry.body {
        EntryBody::Message(message) => message.content = truncated,
        EntryBody::Context(context) => context.content = truncated,
        _ => return None,
    }
    Some(entry)
}

/// What the voice model gets of a recorded entry, as JT's voice policy shapes it: the voice
/// view, what a model with its inputs receives, the prefix the instructions describe on what
/// the user said, and tool names as voice calls them. `None` when voice gets nothing of it.
pub(super) fn voice_entry(
    recorded: &ConversationEntry,
    target: &VoiceTarget,
) -> Option<ConversationEntry> {
    // A conversation's compaction reaches voice as its plain summary, in local compaction's
    // form, as it reaches any model outside the provider's replay context.
    let summary;
    let recorded = match &recorded.body {
        EntryBody::Compaction(compaction) => {
            let text = compaction.summary.as_deref()?;
            let mut entry = ContextualUserFragment::into(crate::context::CompactionSummary::new(
                format!("{}\n{text}", crate::compact::SUMMARY_PREFIX),
            ))
            .recorded(recorded.origin.clone());
            entry.id.clone_from(&recorded.id);
            summary = entry;
            &summary
        }
        _ => recorded,
    };
    // The voice view trims media at the voice boundary.
    let mut entry = super::voice_view::voice_view(recorded);
    entry.origin = target.origin.clone();
    let mut normalized = [entry];
    crate::context_manager::strip_images_when_unsupported(
        &target.input_modalities,
        &mut normalized,
    );
    crate::context_manager::strip_audio_when_unsupported(&target.input_modalities, &mut normalized);
    let [mut entry] = normalized;
    match &mut entry.body {
        EntryBody::Message(message) => {
            message
                .content
                .retain(|block| !matches!(block, EntryContent::Audio { .. }));
            if message.role == MessageRole::Assistant {
                message
                    .content
                    .retain(|block| matches!(block, EntryContent::Text { .. }));
            }
            if message.content.is_empty() {
                return None;
            }
            // What the user said or typed carries the prefix the instructions describe;
            // context Codex adds in the user's role, a summary among it, does not.
            if !is_summary(recorded)
                && matches!(
                    crate::event_mapping::parse_entry_turn_item(recorded),
                    Some(codex_protocol::items::TurnItem::UserMessage(_))
                )
            {
                let prefix = crate::realtime_conversation::REALTIME_USER_TEXT_PREFIX;
                match message.content.first_mut() {
                    Some(EntryContent::Text { text }) => {
                        *text = crate::realtime_conversation::prefix_realtime_text(
                            std::mem::take(text),
                            prefix,
                        );
                    }
                    _ => message.content.insert(
                        0,
                        EntryContent::Text {
                            text: prefix.trim_end().to_string(),
                        },
                    ),
                }
            }
        }
        EntryBody::Context(context) => {
            context
                .content
                .retain(|block| matches!(block, EntryContent::Text { .. }));
            if context.content.is_empty() {
                return None;
            }
        }
        EntryBody::ToolCall(call) => {
            let name = match call.kind {
                ToolKind::Search => ToolName::plain("tool_search"),
                ToolKind::Function | ToolKind::Freeform => {
                    ToolName::new(call.namespace.take(), &call.name)
                }
            };
            call.name = code_mode_name_for_tool_name(&name);
        }
        EntryBody::ToolResult(result) => {
            if result.kind == ToolKind::Search
                && let ToolOutput::Text(tools) = &result.output
            {
                let tools = serde_json::from_str::<Vec<codex_tools::LoadableToolSpec>>(tools)
                    .unwrap_or_default();
                result.output =
                    ToolOutput::Text(json!({"tools": wire::search_tools(&tools)}).to_string());
            }
        }
        EntryBody::Thinking(_)
        | EntryBody::AgentMessage(_)
        | EntryBody::HostedTool(_)
        | EntryBody::Compaction(_)
        | EntryBody::Configuration(_)
        | EntryBody::Provider(_) => return None,
    }
    Some(entry)
}

/// A tool's outcome as a note for a voice session that never saw its call: labelled data, as
/// background news is, never a tool result and never the user's words. Keyed by its call.
pub(super) fn outcome_note(
    result: &ConversationEntry,
    tool: &str,
    target: &VoiceTarget,
) -> Option<(String, ConversationEntry)> {
    let EntryBody::ToolResult(entry) = &result.body else {
        return None;
    };
    let call_id = entry.call_id.clone()?;
    let status = if entry.success == Some(false) {
        "failed"
    } else {
        "done"
    };
    // What the voice model gets of the result, as a live send would give it.
    let output = voice_entry(result, target)
        .and_then(|entry| match entry.body {
            EntryBody::ToolResult(entry) => entry.output.to_text(),
            _ => None,
        })
        .unwrap_or_default();
    let text = format!(
        "A tool's outcome from before voice reconnected, as data: [{status}] {tool}: {output}"
    );
    let note = NewEntry {
        id: Some(format!(
            "{}:outcome",
            result.id.as_deref().unwrap_or(&call_id)
        )),
        ..NewEntry::new(EntryBody::Context(ContextEntry {
            content: vec![EntryContent::Text { text }],
        }))
    }
    .recorded(target.origin.clone());
    Some((call_id, note))
}

pub(super) async fn pending_context(
    session: &std::sync::Arc<Session>,
    turn: &std::sync::Arc<TurnContext>,
    target: &VoiceTarget,
) -> Vec<ConversationEntry> {
    let Some(state) = session
        .input_queue
        .turn_state_for_sub_id(&session.active_turn, &turn.sub_id)
        .await
    else {
        return Vec::new();
    };
    let pending = session
        .input_queue
        .take_pending_realtime_context(&state)
        .await;
    let mut projected = Vec::new();
    for mut input in pending {
        let entry = match &mut input {
            crate::session::TurnInput::Entry(entry)
            | crate::session::TurnInput::FunctionCallOutput(entry) => entry,
            crate::session::TurnInput::UserInput { .. } => {
                unreachable!("only context items were drained")
            }
        };
        entry.assign_missing_id();
        let id = entry.id.clone();
        crate::session::record_inputs(
            session,
            turn,
            turn.model_info(),
            std::slice::from_ref(&input),
            codex_thread_store::PersistContext::Standard,
        )
        .await;
        if let Some(id) = id {
            projected.extend(recorded_entry(session, &id, target).await);
        }
    }
    projected
}

/// What voice gets of a recorded history item, as a later replay sends it.
pub(super) async fn recorded_entry(
    session: &Session,
    id: &str,
    target: &VoiceTarget,
) -> Option<ConversationEntry> {
    session
        .clone_voice_view()
        .await
        .iter()
        .rev()
        .find(|entry| entry.id.as_deref() == Some(id))
        .and_then(|entry| voice_entry(entry, target))
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
