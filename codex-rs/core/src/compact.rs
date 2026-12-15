use std::sync::Arc;

pub(crate) mod realtime;

use crate::Prompt;
use crate::client::ModelClientSession;
use crate::client_common::ResponseEvent;
use crate::context::CompactionSummary;
use crate::context::ContextualUserFragment;
use crate::context::world_state::WorldState;
use crate::context_manager::ContextManager;
use crate::responses_metadata::CodexResponsesMetadata;
use crate::responses_metadata::CompactionTurnMetadata;
#[cfg(test)]
use crate::session::PreviousTurnSettings;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::turn::get_last_assistant_message_from_turn;
use crate::session::turn_context::TurnContext;
use crate::state::AutoCompactWindowIds;
use codex_async_utils::backoff;
use codex_history::entry::AgentContent;
use codex_history::entry::ContextEntry;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::items::ContextCompactionItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::protocol::WarningEvent;
use codex_protocol::user_input::UserInput;
use codex_rollout_trace::InferenceTraceContext;
use codex_turn_facts::CompactionImplementation;
use codex_turn_facts::CompactionPhase;
use codex_turn_facts::CompactionReason;
use codex_turn_facts::CompactionTrigger;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_output_truncation::approx_token_count;
use codex_utils_output_truncation::truncate_text;
use futures::prelude::*;
use tracing::error;

pub use codex_prompts::SUMMARIZATION_PROMPT;
pub use codex_prompts::SUMMARY_PREFIX;
const COMPACT_USER_MESSAGE_MAX_TOKENS: usize = 20_000;

/// Controls whether compaction replacement history must include initial context.
///
/// Pre-turn/manual compaction variants use `DoNotInject`: they replace history with a summary and
/// clear `reference_context_item`, so the next regular turn will fully reinject initial context
/// after compaction.
///
/// Mid-turn compaction must use `BeforeLastUserMessage` because the model is trained to see the
/// compaction summary as the last item in history after mid-turn compaction; we therefore inject
/// initial context into the replacement history just above the last real user message.
pub(crate) enum InitialContextInjection {
    BeforeLastUserMessage {
        world_state: Arc<WorldState>,
        step_context: Arc<StepContext>,
    },
    DoNotInject,
}

/// Metadata for a new compaction checkpoint, kept separate from its replacement history.
///
/// `Session::replace_compacted_history` assigns missing item IDs before constructing the persisted
/// `CompactedItem`, ensuring the live and persisted histories remain identical.
pub(crate) struct CompactedHistoryMetadata {
    pub(crate) origin: codex_history::entry::EntryOrigin,
    pub(crate) message: String,
    /// The plain summary a provider's compaction carries, for models that cannot read it.
    pub(crate) compaction_summary: Option<String>,
    pub(crate) window_number: u64,
    pub(crate) window_ids: AutoCompactWindowIds,
}

pub(crate) async fn build_compaction_initial_context(
    sess: &Session,
    initial_context_injection: &InitialContextInjection,
) -> (Vec<NewEntry>, Option<Arc<WorldState>>) {
    // Return the rendered state with its items so history and its baseline stay identical.
    match initial_context_injection {
        InitialContextInjection::BeforeLastUserMessage {
            world_state,
            step_context,
        } => {
            let items = sess
                .build_initial_context_with_world_state(step_context, world_state.as_ref())
                .await;
            (items, Some(Arc::clone(world_state)))
        }
        InitialContextInjection::DoNotInject => (Vec::new(), None),
    }
}

pub(crate) async fn run_inline_auto_compact_task(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    initial_context_injection: InitialContextInjection,
    reason: CompactionReason,
    phase: CompactionPhase,
) -> CodexResult<()> {
    let prompt = turn_context
        .config
        .compact_prompt
        .as_deref()
        .unwrap_or(SUMMARIZATION_PROMPT)
        .to_string();
    let input = vec![UserInput::Text {
        text: prompt,
        // Compaction prompt is synthesized; no UI element ranges to preserve.
        text_elements: Vec::new(),
    }];

    run_compact_task_inner(
        sess,
        turn_context,
        input,
        initial_context_injection,
        CompactionTrigger::Auto,
        reason,
        phase,
    )
    .await?;
    Ok(())
}

pub(crate) async fn run_compact_task(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    input: Vec<UserInput>,
) -> CodexResult<()> {
    let start_event = EventMsg::TurnStarted(TurnStartedEvent {
        turn_id: turn_context.sub_id.clone(),
        trace_id: turn_context.trace_id.clone(),
        started_at: turn_context.turn_timing_state.started_at_unix_secs().await,
        model_context_window: turn_context.model_context_window(),
        collaboration_mode_kind: turn_context.mode(),
    });
    sess.send_event(&turn_context, start_event).await;
    run_compact_task_inner(
        sess.clone(),
        turn_context,
        input,
        InitialContextInjection::DoNotInject,
        CompactionTrigger::Manual,
        CompactionReason::UserRequested,
        CompactionPhase::StandaloneTurn,
    )
    .await?;
    Ok(())
}

async fn run_compact_task_inner(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    input: Vec<UserInput>,
    initial_context_injection: InitialContextInjection,
    trigger: CompactionTrigger,
    reason: CompactionReason,
    phase: CompactionPhase,
) -> CodexResult<()> {
    let compaction_metadata =
        CompactionTurnMetadata::new(trigger, reason, CompactionImplementation::Responses, phase);
    let result = run_compact_task_inner_impl(
        Arc::clone(&sess),
        Arc::clone(&turn_context),
        input,
        initial_context_injection,
        compaction_metadata,
    )
    .await;
    result.map(|_| ())
}

async fn run_compact_task_inner_impl(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    input: Vec<UserInput>,
    initial_context_injection: InitialContextInjection,
    compaction_metadata: CompactionTurnMetadata,
) -> CodexResult<String> {
    let compaction_item = TurnItem::ContextCompaction(ContextCompactionItem::new());
    sess.emit_turn_item_started(&turn_context, &compaction_item)
        .await;

    let mut history = sess.clone_history().await;
    history.record_new_entries(
        crate::history_entries::user_input_entry(input),
        turn_context.model_info().truncation_policy.into(),
        &crate::history_entries::turn_origin(&turn_context),
    );

    let max_retries = turn_context.provider.info().stream_max_retries();
    let mut retries = 0;
    let mut client_session = sess.services.model_client.new_session();
    // Reuse one client session so turn-scoped state (sticky routing, websocket incremental
    // request tracking)
    // survives retries within this compact turn.
    let responses_metadata = sess
        .compaction_responses_metadata(turn_context.as_ref(), compaction_metadata)
        .await;

    loop {
        // Clone is required because of the loop
        let turn_input = history.clone().for_prompt(
            &turn_context.model_info().input_modalities,
            &crate::history_entries::turn_origin(&turn_context),
        );
        let turn_input_len = turn_input.len();
        let prompt = Prompt {
            input: turn_input,
            base_instructions: sess.get_prompt_base_instructions().await,
            ..Default::default()
        };
        let attempt_result = drain_to_completed(
            &sess,
            turn_context.as_ref(),
            &mut client_session,
            &responses_metadata,
            &prompt,
            SummaryDestination::Conversation,
            COMPACTION_TASK,
        )
        .await;

        match attempt_result {
            Ok(_) => break,
            Err(err)
                if matches!(
                    err.details(),
                    CodexErrorDetails::Interrupted | CodexErrorDetails::TurnAborted
                ) =>
            {
                return Err(err);
            }
            Err(e) if matches!(e.details(), CodexErrorDetails::SessionBudgetExceeded) => {
                // Pre-turn failures are reported after preserving the incoming prompt.
                if !matches!(compaction_metadata.phase(), CompactionPhase::PreTurn) {
                    let event = EventMsg::Error(e.to_error_event(/*message_prefix*/ None));
                    sess.send_event(&turn_context, event).await;
                }
                return Err(e);
            }
            Err(e) if matches!(e.details(), CodexErrorDetails::ContextWindowExceeded) => {
                if turn_input_len > 1 {
                    // Trim from the beginning to preserve cache (prefix-based) and keep recent messages intact.
                    error!(
                        "Context window exceeded while compacting; removing oldest history item. Error: {e}"
                    );
                    history.remove_first_item();
                    retries = 0;
                    continue;
                }
                sess.set_total_tokens_full(turn_context.as_ref()).await;
                if !matches!(compaction_metadata.phase(), CompactionPhase::PreTurn) {
                    let event = EventMsg::Error(e.to_error_event(/*message_prefix*/ None));
                    sess.send_event(&turn_context, event).await;
                }
                return Err(e);
            }
            Err(e) => {
                if retries < max_retries {
                    retries += 1;
                    let delay = backoff(retries);
                    sess.notify_stream_error(
                        turn_context.as_ref(),
                        format!("Reconnecting... {retries}/{max_retries}"),
                        e,
                    )
                    .await;
                    tokio::time::sleep(delay).await;
                    continue;
                } else {
                    if !matches!(compaction_metadata.phase(), CompactionPhase::PreTurn) {
                        let event = EventMsg::Error(e.to_error_event(/*message_prefix*/ None));
                        sess.send_event(&turn_context, event).await;
                    }
                    return Err(e);
                }
            }
        }
    }

    let history_snapshot = sess.clone_history().await;
    let history_entries = history_snapshot.entries();
    let summary_suffix = last_assistant_message(history_entries).unwrap_or_default();
    let summary_text = format!("{SUMMARY_PREFIX}\n{summary_suffix}");
    let user_messages = collect_user_messages(history_entries);
    let origin = crate::history_entries::turn_origin(&turn_context);

    let mut new_history =
        build_compacted_history(Vec::new(), &user_messages, &summary_text, &origin);
    if let Some(summary_entry) = new_history.last_mut() {
        // This replacement history skips `record_conversation_items`; only the appended summary
        // belongs to this compaction turn.
        let metadata = summary_entry.metadata.get_or_insert_with(Default::default);
        metadata
            .turn_id
            .get_or_insert_with(|| turn_context.sub_id.clone());
    }
    let (window_number, window_ids) = sess.advance_auto_compact_window().await;

    let (initial_context, world_state_baseline) =
        build_compaction_initial_context(sess.as_ref(), &initial_context_injection).await;
    if !initial_context.is_empty() {
        new_history = insert_initial_context_before_last_real_user_or_summary(
            new_history,
            initial_context
                .into_iter()
                .map(|entry| entry.recorded(origin.clone()))
                .collect(),
        );
    }
    let reference_context_item = match initial_context_injection {
        InitialContextInjection::DoNotInject => None,
        InitialContextInjection::BeforeLastUserMessage { .. } => {
            Some(turn_context.to_turn_context_item())
        }
    };
    sess.replace_compacted_entries(
        new_history,
        reference_context_item,
        world_state_baseline,
        CompactedHistoryMetadata {
            origin,
            message: summary_text,
            compaction_summary: None,
            window_number,
            window_ids,
        },
    )
    .await;
    sess.recompute_token_usage(&turn_context).await;

    sess.emit_turn_item_completed(&turn_context, compaction_item)
        .await;
    let warning = EventMsg::Warning(WarningEvent {
        message: "Heads up: Long threads and multiple compactions can cause the model to be less accurate. Start a new thread when possible to keep threads small and targeted.".to_string(),
    });
    sess.send_event(&turn_context, warning).await;
    Ok(summary_suffix)
}

/// A message entry's non-empty text blocks, one per line.
pub fn message_entry_text(body: &EntryBody) -> Option<String> {
    let (EntryBody::Message(MessageEntry { content, .. })
    | EntryBody::Context(ContextEntry { content })) = body
    else {
        return None;
    };
    let pieces = content
        .iter()
        .filter_map(|block| match block {
            EntryContent::Text { text } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    (!pieces.is_empty()).then(|| pieces.join("\n"))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CompactedUserMessage<'a> {
    // Flattened text is only for the existing budget and truncation policy.
    // Whole text messages are kept as the entries they are.
    // Borrow from the history snapshot until selected output is materialized.
    message: String,
    original: &'a ConversationEntry,
}

/// The user's messages in `entries`, without earlier compaction summaries.
pub(crate) fn collect_user_messages(
    entries: &[ConversationEntry],
) -> Vec<CompactedUserMessage<'_>> {
    entries
        .iter()
        .filter_map(|entry| {
            let Some(TurnItem::UserMessage(user)) =
                crate::event_mapping::parse_entry_turn_item(entry)
            else {
                return None;
            };
            let message = user.message();
            (!is_summary_message(&message)).then_some(CompactedUserMessage {
                message,
                original: entry,
            })
        })
        .collect()
}

pub(crate) fn is_summary_message(message: &str) -> bool {
    message.starts_with(format!("{SUMMARY_PREFIX}\n").as_str())
}

/// What placing initial context in a replacement history needs to know about an item, for
/// stored entries and for a provider's compaction output alike.
pub(crate) trait ReplacementItem {
    /// An agent message other than a final answer.
    fn is_working_agent_message(&self) -> bool;
    /// The text of a user message, compaction summaries included.
    fn user_message_text(&self) -> Option<String>;
    fn is_compaction(&self) -> bool;
}

pub(crate) fn is_final_answer(text: &str) -> bool {
    text.starts_with("Message Type: FINAL_ANSWER\n")
}

impl ReplacementItem for ConversationEntry {
    fn is_working_agent_message(&self) -> bool {
        matches!(&self.body, EntryBody::AgentMessage(message)
        if !matches!(
            message.content.first(),
            Some(AgentContent::Text { text }) if is_final_answer(text)
        ))
    }

    fn user_message_text(&self) -> Option<String> {
        match crate::event_mapping::parse_entry_turn_item(self) {
            Some(TurnItem::UserMessage(user)) => Some(user.message()),
            _ => None,
        }
    }

    fn is_compaction(&self) -> bool {
        matches!(&self.body, EntryBody::Compaction(_))
    }
}

/// Inserts canonical initial context into compacted replacement history at the
/// model-expected boundary.
///
/// Placement rules:
/// - Prefer immediately before the last real user or agent message.
/// - If no real user messages remain, insert before the compaction summary so
///   the summary stays last.
/// - If there are no user messages, insert before the last compaction item so
///   that item remains last (remote compaction may return only compaction items).
/// - If there are no user messages or compaction items, append the context.
pub(crate) fn insert_initial_context_before_last_real_user_or_summary<T: ReplacementItem>(
    mut compacted_history: Vec<T>,
    initial_context: Vec<T>,
) -> Vec<T> {
    let mut last_user_or_summary_index = None;
    let mut last_real_user_index = None;
    for (i, item) in compacted_history.iter().enumerate().rev() {
        if item.is_working_agent_message() {
            last_real_user_index = Some(i);
            break;
        }
        let Some(message) = item.user_message_text() else {
            continue;
        };
        // Compaction summaries are encoded as user messages, so track both:
        // the last real user message (preferred insertion point) and the last
        // user-message-like item (fallback summary insertion point).
        last_user_or_summary_index.get_or_insert(i);
        if !is_summary_message(&message) {
            last_real_user_index = Some(i);
            break;
        }
    }
    let last_compaction_index = compacted_history
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, item)| item.is_compaction().then_some(i));
    let insertion_index = last_real_user_index
        .or(last_user_or_summary_index)
        .or(last_compaction_index);

    // Re-inject canonical context from the current session since we stripped it
    // from the pre-compaction history. Prefer placing it before the last real
    // user message; if there is no real user message left, place it before the
    // summary or compaction item so the compaction item remains last.
    if let Some(insertion_index) = insertion_index {
        compacted_history.splice(insertion_index..insertion_index, initial_context);
    } else {
        compacted_history.extend(initial_context);
    }

    compacted_history
}

/// The replacement history local compaction leaves: `initial_context`, the user's latest
/// messages within a budget, and the summary, recorded under `origin`.
pub(crate) fn build_compacted_history(
    initial_context: Vec<ConversationEntry>,
    user_messages: &[CompactedUserMessage<'_>],
    summary_text: &str,
    origin: &EntryOrigin,
) -> Vec<ConversationEntry> {
    build_compacted_history_with_limit(
        initial_context,
        user_messages,
        summary_text,
        origin,
        COMPACT_USER_MESSAGE_MAX_TOKENS,
    )
}

fn build_compacted_history_with_limit(
    mut history: Vec<ConversationEntry>,
    user_messages: &[CompactedUserMessage<'_>],
    summary_text: &str,
    origin: &EntryOrigin,
    max_tokens: usize,
) -> Vec<ConversationEntry> {
    let mut selected_messages = Vec::new();
    if max_tokens > 0 {
        let mut remaining = max_tokens;
        for message in user_messages.iter().rev() {
            if remaining == 0 {
                break;
            }
            let tokens = approx_token_count(&message.message);
            let EntryBody::Message(body) = &message.original.body else {
                continue;
            };
            let mut entry = message.original.clone();
            if tokens <= remaining
                && body
                    .content
                    .iter()
                    .all(|block| matches!(block, EntryContent::Text { .. }))
            {
                entry.body = EntryBody::Message(MessageEntry {
                    phase: None,
                    ..body.clone()
                });
            } else {
                // Rebuild only the text fallback; never clone discarded media.
                if let Some(kinds) = entry
                    .metadata
                    .as_mut()
                    .and_then(|metadata| metadata.content_item_kinds.as_mut())
                {
                    *kinds = vec![ContentItemKind("user.text".to_owned())];
                }
                entry.body = EntryBody::Message(MessageEntry {
                    role: MessageRole::User,
                    content: vec![EntryContent::Text {
                        text: truncate_text(&message.message, TruncationPolicy::Tokens(remaining)),
                    }],
                    phase: None,
                    signature: None,
                });
            }
            selected_messages.push(entry);
            if tokens > remaining {
                break;
            }
            remaining = remaining.saturating_sub(tokens);
        }
        selected_messages.reverse();
    }
    history.extend(selected_messages);

    let summary_text = if summary_text.is_empty() {
        "(no summary available)".to_string()
    } else {
        summary_text.to_string()
    };
    history.push(
        ContextualUserFragment::into(CompactionSummary::new(summary_text)).recorded(origin.clone()),
    );

    history
}

/// The last assistant message's text in `entries`, without hidden markup.
pub(crate) fn last_assistant_message(entries: &[ConversationEntry]) -> Option<String> {
    entries.iter().rev().find_map(|entry| {
        if !matches!(
            &entry.body,
            EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                ..
            })
        ) {
            return None;
        }
        crate::stream_events_utils::last_assistant_message_from_body(&entry.body)
    })
}

/// A plain summary of `history` from the compaction prompt, recorded nowhere: the copy of a
/// provider's compaction that any model can read.
pub(crate) async fn summarize_for_checkpoint(
    sess: &Session,
    turn_context: &TurnContext,
    mut history: ContextManager,
    compaction_metadata: CompactionTurnMetadata,
    client_session: Option<&mut ModelClientSession>,
) -> CodexResult<String> {
    let compact_prompt = turn_context
        .config
        .compact_prompt
        .as_deref()
        .unwrap_or(SUMMARIZATION_PROMPT)
        .to_string();
    let origin = crate::history_entries::turn_origin(turn_context);
    let base_instructions = sess.get_prompt_base_instructions().await;
    crate::compact_remote::trim_function_call_history_to_fit_context_window(
        &mut history,
        turn_context,
        &base_instructions,
    );
    let mut request = crate::history_entries::user_input_entry(vec![UserInput::Text {
        text: compact_prompt,
        text_elements: Vec::new(),
    }]);
    request.iter_mut().for_each(NewEntry::assign_missing_id);
    history.record_new_entries(
        request,
        turn_context.model_info().truncation_policy.into(),
        &origin,
    );
    let responses_metadata = sess
        .compaction_responses_metadata(turn_context, compaction_metadata)
        .await;
    // The compaction's own session when it has one, so a turn's connection is reused.
    let mut own_session = None;
    let client_session = match client_session {
        Some(client_session) => client_session,
        None => own_session.insert(sess.services.model_client.new_session()),
    };
    let max_retries = turn_context.provider.info().stream_max_retries();
    let mut retries = 0;
    loop {
        let prompt = Prompt {
            input: history
                .clone()
                .for_prompt(&turn_context.model_info().input_modalities, &origin),
            base_instructions: base_instructions.clone(),
            ..Default::default()
        };
        match drain_to_completed(
            sess,
            turn_context,
            client_session,
            &responses_metadata,
            &prompt,
            SummaryDestination::Isolated,
            COMPACTION_TASK,
        )
        .await
        {
            Ok((_, output)) => {
                let summary =
                    get_last_assistant_message_from_turn(output.iter()).unwrap_or_default();
                if summary.trim().is_empty() {
                    return Err(CodexErr::Stream("compaction summary was empty".into()));
                }
                return Ok(summary);
            }
            Err(err)
                if matches!(err.details(), CodexErrorDetails::ContextWindowExceeded)
                    && prompt.input.len() > 1 =>
            {
                // Match local compaction's overflow recovery, retaining the summary request.
                history.remove_first_item();
                retries = 0;
            }
            Err(err) => {
                if matches!(
                    err.details(),
                    CodexErrorDetails::Interrupted
                        | CodexErrorDetails::TurnAborted
                        | CodexErrorDetails::SessionBudgetExceeded
                        | CodexErrorDetails::ContextWindowExceeded
                ) || retries >= max_retries
                {
                    return Err(err);
                }
                retries += 1;
                tokio::time::sleep(backoff(retries)).await;
            }
        }
    }
}

enum SummaryDestination {
    Conversation,
    Isolated,
}

/// The auxiliary job a compaction's model calls are counted under.
pub(crate) const COMPACTION_TASK: &str = "compaction";

/// Streams one summary response, its usage counted under `auxiliary_task`.
async fn drain_to_completed(
    sess: &Session,
    turn_context: &TurnContext,
    client_session: &mut ModelClientSession,
    responses_metadata: &CodexResponsesMetadata,
    prompt: &Prompt,
    destination: SummaryDestination,
    auxiliary_task: &str,
) -> CodexResult<(String, Vec<NewEntry>)> {
    let mut output = Vec::new();
    let mut stream = client_session
        .stream(
            prompt,
            turn_context.model_info(),
            &turn_context.session_telemetry,
            turn_context.reasoning_effort().cloned(),
            turn_context.reasoning_summary(),
            turn_context.config.service_tier.clone(),
            responses_metadata,
            // Rollout tracing currently models remote compaction only; local compaction streams
            // are left untraced until the reducer has a first-class local compaction lifecycle.
            &InferenceTraceContext::disabled(),
        )
        .await?;
    loop {
        let maybe_event = stream.next().await;
        let Some(event) = maybe_event else {
            return Err(CodexErr::Stream(
                "stream closed before response.completed".into(),
            ));
        };
        match event {
            Ok(ResponseEvent::OutputItemDone(entry)) => match destination {
                SummaryDestination::Conversation => {
                    sess.record_conversation_items(
                        turn_context,
                        turn_context.model_info(),
                        vec![entry],
                    )
                    .await;
                }
                SummaryDestination::Isolated => output.push(entry),
            },
            Ok(ResponseEvent::ServerReasoningIncluded(included)) => {
                sess.set_server_reasoning_included(included).await;
            }
            Ok(ResponseEvent::RateLimits(snapshot)) => {
                sess.update_rate_limits(turn_context, snapshot).await;
            }
            Ok(ResponseEvent::Completed {
                response_id,
                token_usage,
                usage_metadata,
                ..
            }) => {
                sess.record_observed_response_completed(
                    turn_context,
                    &crate::history_entries::turn_origin(turn_context),
                    &response_id,
                    token_usage.as_ref(),
                    usage_metadata.as_ref(),
                    client_session.usage_route(),
                    Some(auxiliary_task),
                )
                .await;
                sess.update_token_usage_info(turn_context, token_usage.as_ref())
                    .await?;
                return Ok((response_id, output));
            }
            Ok(_) => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
