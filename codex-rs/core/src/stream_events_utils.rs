use std::pin::Pin;
use std::sync::Arc;

use codex_extension_api::ExtensionData;
use codex_history::entry::AgentMessageEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::HostedToolKind;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_otel::TelemetryItem;
use codex_protocol::items::TurnItem;
use codex_utils_stream_parser::strip_citations;
use tokio_util::sync::CancellationToken;

use crate::event_mapping::parse_streamed_turn_item;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::thinking_steps::StepKind;
use crate::session::turn_context::TurnContext;
use crate::tools::parallel::ToolCallRuntime;
use crate::tools::router::ToolRouter;
use codex_memories_read::citations::parse_memory_citation;
use codex_memories_read::citations::thread_ids_from_memory_citation;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::memory_citation::MemoryCitation;
use codex_protocol::tool_call::ToolKind;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolResultEntry;
use codex_rollout::state_db;
use codex_tools::ToolName;
use futures::Future;
use tracing::debug;
use tracing::instrument;
use tracing::warn;

fn strip_hidden_assistant_markup(text: &str) -> String {
    let (without_citations, _) = strip_citations(text);
    without_citations
}

fn strip_hidden_assistant_markup_and_parse_memory_citation(
    text: &str,
) -> (
    String,
    Option<codex_protocol::memory_citation::MemoryCitation>,
) {
    let (without_citations, citations) = strip_citations(text);
    (without_citations, parse_memory_citation(citations))
}

/// The text of an assistant message, as the model wrote it, with any hidden markup.
pub(crate) fn raw_assistant_text(body: &EntryBody) -> Option<String> {
    match body {
        EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content,
            ..
        }) => Some(
            content
                .iter()
                .filter_map(|block| match block {
                    EntryContent::Text { text } => Some(text.as_str()),
                    EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
                })
                .collect(),
        ),
        // A communication the model sent as an assistant message reads as what it sent.
        EntryBody::AgentMessage(AgentMessageEntry {
            carried_as_message: Some(carried),
            ..
        }) => Some(carried.text.clone()),
        _ => None,
    }
}

/// Persist a completed model item and record any cited memory usage.
pub(crate) async fn record_completed_response_item(
    sess: &Session,
    step_context: &StepContext,
    entry: &NewEntry,
) {
    record_completed_response_item_with_finalized_facts(
        sess,
        step_context,
        entry,
        /*finalized_facts*/ None,
    )
    .await;
}

pub(crate) async fn record_completed_response_item_with_finalized_facts(
    sess: &Session,
    step_context: &StepContext,
    entry: &NewEntry,
    finalized_facts: Option<&FinalizedTurnItemFacts>,
) {
    let turn_context = step_context.turn.as_ref();
    sess.record_conversation_items(
        turn_context,
        &step_context.settings.model_info,
        vec![entry.clone()],
    )
    .await;
    mark_thread_memory_mode_polluted_if_external_entry(sess, turn_context, &entry.body).await;
    let has_memory_citation = if let Some(memory_citation) =
        finalized_facts.and_then(|facts| facts.memory_citation.as_ref())
    {
        record_stage1_output_usage_for_memory_citation(
            sess.services.state_db.as_ref(),
            memory_citation,
        )
        .await
    } else {
        record_stage1_output_usage_and_detect_memory_citation(
            sess.services.state_db.as_ref(),
            &entry.body,
        )
        .await
    };
    if has_memory_citation {
        sess.record_memory_citation_for_turn(&turn_context.sub_id)
            .await;
    }
}

/// Whether an entry may hold context from outside the conversation: a tool search, a web
/// search, or a tool result that answers no call.
pub(crate) fn entry_may_include_external_context(body: &EntryBody) -> bool {
    match body {
        EntryBody::ToolCall(call) => call.kind == ToolKind::Search,
        EntryBody::ToolResult(result) => {
            result.kind == ToolKind::Search
                || (result.kind == ToolKind::Function && result.call_id.is_none())
        }
        EntryBody::HostedTool(hosted) => matches!(
            hosted.kind,
            HostedToolKind::WebSearch | HostedToolKind::ToolSearch
        ),
        _ => false,
    }
}

/// Marks the thread's memories polluted when `body` may hold external context.
pub(crate) async fn mark_thread_memory_mode_polluted_if_external_entry(
    sess: &Session,
    turn_context: &TurnContext,
    body: &EntryBody,
) {
    if !turn_context.config.memories.disable_on_external_context
        || !entry_may_include_external_context(body)
    {
        return;
    }
    state_db::mark_thread_memory_mode_polluted(
        sess.services.state_db.as_deref(),
        sess.thread_id,
        "record_completed_response_item",
    )
    .await;
}

async fn record_stage1_output_usage_and_detect_memory_citation(
    state_db_ctx: Option<&state_db::StateDbHandle>,
    body: &EntryBody,
) -> bool {
    let Some(raw_text) = raw_assistant_text(body) else {
        return false;
    };

    let (_, citations) = strip_citations(&raw_text);
    let Some(memory_citation) = parse_memory_citation(citations) else {
        return false;
    };
    record_stage1_output_usage_for_memory_citation(state_db_ctx, &memory_citation).await
}

async fn record_stage1_output_usage_for_memory_citation(
    state_db_ctx: Option<&state_db::StateDbHandle>,
    memory_citation: &MemoryCitation,
) -> bool {
    let thread_ids = thread_ids_from_memory_citation(memory_citation);
    if thread_ids.is_empty() {
        return true;
    }

    if let Some(db) = state_db_ctx {
        let _ = db.memories().record_stage1_output_usage(&thread_ids).await;
    }
    true
}

/// Handle a completed output item from the model stream, recording it and
/// queuing any tool execution futures. This records items immediately so
/// history and rollout stay in sync even if the turn is later cancelled.
pub(crate) type InFlightFuture<'f> = Pin<Box<dyn Future<Output = Result<NewEntry>> + Send + 'f>>;

#[derive(Default)]
pub(crate) struct OutputItemResult {
    pub last_agent_message: Option<String>,
    pub needs_follow_up: bool,
    pub tool_future: Option<InFlightFuture<'static>>,
    /// In a step of slow thinking: the call this item made, run or refused.
    pub step_call: Option<StepCall>,
    /// In a step of slow thinking: the text to speak, with its entry's id, if the reply ends
    /// without a call.
    pub answer: Option<(String, String)>,
}

/// A call made in a step of slow thinking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepCall {
    /// `steps` is how many of a task's steps the call takes: each of a driver batch's steps.
    Ran {
        tool: ToolName,
        call_id: String,
        steps: u16,
    },
    Refused,
}

/// A step's rules for the calls of one reply, in slow thinking.
#[derive(Clone)]
pub(crate) struct StepAdmission {
    pub kind: StepKind,
    /// Calls the reply made before this item.
    pub earlier_calls: usize,
    /// A worker batch must leave the task's final step for its result.
    pub max_batch_steps: Option<u16>,
}

pub(crate) struct HandleOutputCtx {
    pub sess: Arc<Session>,
    pub step_context: Arc<StepContext>,
    pub turn_store: Arc<ExtensionData>,
    pub tool_runtime: ToolCallRuntime,
    pub cancellation_token: CancellationToken,
    /// The step's rules, when slow thinking takes the turn step by step.
    pub step: Option<StepAdmission>,
}

pub(crate) async fn apply_turn_item_contributors(
    sess: &Session,
    turn_store: &ExtensionData,
    item: &mut TurnItem,
) {
    let contributors = sess.services.extensions.turn_item_contributors().to_vec();
    for contributor in contributors {
        if let Err(err) = contributor
            .contribute(&sess.services.thread_extension_data, turn_store, item)
            .await
        {
            warn!("turn item contributor failed: {err}");
        }
    }
}

pub(crate) enum TurnItemContributorPolicy<'a> {
    Skip,
    Run(&'a ExtensionData),
}

pub(crate) struct FinalizedTurnItem {
    pub(crate) turn_item: TurnItem,
    pub(crate) facts: FinalizedTurnItemFacts,
}

#[derive(Clone, Default)]
pub(crate) struct FinalizedTurnItemFacts {
    pub(crate) memory_citation: Option<MemoryCitation>,
    pub(crate) last_agent_message: Option<String>,
}

pub(crate) async fn finalize_non_tool_response_item(
    sess: &Session,
    contributor_policy: TurnItemContributorPolicy<'_>,
    entry: &NewEntry,
) -> Option<FinalizedTurnItem> {
    let turn_item = handle_non_tool_response_item(sess, contributor_policy, entry).await?;
    let (memory_citation, last_agent_message) = match &turn_item {
        TurnItem::AgentMessage(agent_message) => {
            let combined = agent_message
                .content
                .iter()
                .map(|entry| match entry {
                    codex_protocol::items::AgentMessageContent::Text { text } => text.as_str(),
                })
                .collect::<String>();
            let last_agent_message = if combined.trim().is_empty() {
                None
            } else {
                Some(combined)
            };
            (agent_message.memory_citation.clone(), last_agent_message)
        }
        _ => (None, None),
    };
    Some(FinalizedTurnItem {
        turn_item,
        facts: FinalizedTurnItemFacts {
            memory_citation,
            last_agent_message,
        },
    })
}

/// The chat's row for a call JT turned down before it reached the tool: started and failed with
/// `error`, as the registry does for a call it refuses.
async fn never_ran(ctx: &HandleOutputCtx, call: &crate::tools::router::ToolCall, error: String) {
    let record = crate::tools::call_items::ToolCallRecord::new(
        &call.call_id,
        &call.tool_name,
        &call.payload,
        std::time::Instant::now(),
    );
    record.start(&ctx.sess, &ctx.step_context.turn).await;
    record.fail(&ctx.sess, &ctx.step_context.turn, error).await;
}

#[instrument(level = "trace", skip_all)]
pub(crate) async fn handle_output_item_done(
    ctx: &mut HandleOutputCtx,
    entry: NewEntry,
    previously_active_item: Option<TurnItem>,
) -> Result<OutputItemResult> {
    let mut output = OutputItemResult::default();

    // Count what the model called, even if admission, parsing or cancellation prevents it
    // from running. Nested code-mode calls do not arrive as model output items.
    if let EntryBody::ToolCall(call) = &entry.body {
        let name =
            ToolName::new(call.namespace.clone(), call.name.clone()).with_default_namespace();
        ctx.sess.record_tool_call(
            &ctx.step_context.turn,
            ctx.step_context.tool_router.canonical_tool_name(&name),
        );
    }

    // A response or tool call settles the requests a delegated inference saw, unless a
    // hand-over already replaced the inference; then it is dropped.
    let decision = matches!(
        &entry.body,
        EntryBody::ToolCall(_)
            | EntryBody::HostedTool(_)
            | EntryBody::AgentMessage(_)
            | EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                ..
            })
    );
    let settled = if decision {
        let Some(settled) = ctx
            .sess
            .reasoning_delegation
            .accept(&ctx.step_context.turn.sub_id)
        else {
            return Ok(output);
        };
        settled
    } else {
        Vec::new()
    };

    // A tool call the model made becomes the call JT runs.
    let call = match &entry.body {
        EntryBody::ToolCall(call) => ToolRouter::build_tool_call(call.clone()),
        _ => Ok(None),
    };
    match call {
        // A call the step does not allow is recorded with a result saying so, and never runs.
        Ok(Some(call))
            if let Some(refusal) = ctx.step.as_ref().and_then(|step| {
                step.kind
                    .refusal(&call.tool_name, step.earlier_calls)
                    .or_else(|| {
                        let remaining = step.max_batch_steps?;
                        let requested =
                            crate::tools::worker_gate::steps_taken(&call.tool_name, &call.payload);
                        (requested > 1 && requested > remaining).then(|| {
                            format!(
                                "This batch needs {requested} steps, but the task has only \
                             {remaining} action steps left before its final result. \
                             Nothing was run; use a smaller batch."
                            )
                        })
                    })
            }) =>
        {
            tracing::warn!(
                thread_id = %ctx.sess.thread_id,
                "refused a call the step does not allow: {}",
                call.tool_name,
            );
            record_completed_response_item(ctx.sess.as_ref(), ctx.step_context.as_ref(), &entry)
                .await;
            // The chat shows the call that never ran, failed with why, as voice's refusals.
            never_ran(ctx, &call, refusal.clone()).await;
            let response = NewEntry::new(EntryBody::ToolResult(codex_tools::tool_result(
                &call.call_id,
                &call.payload,
                ToolOutput::Text(refusal),
                Some(false),
            )));
            ctx.sess
                .record_conversation_items(
                    &ctx.step_context.turn,
                    &ctx.step_context.settings.model_info,
                    vec![response],
                )
                .await;
            output.needs_follow_up = true;
            output.step_call = Some(StepCall::Refused);
        }
        // The model emitted a tool call; log it, persist the item immediately, and queue the tool execution.
        Ok(Some(call)) => {
            tracing::info!(
                thread_id = %ctx.sess.thread_id,
                "ToolCall: {}",
                call.tool_name,
            );

            record_completed_response_item(ctx.sess.as_ref(), ctx.step_context.as_ref(), &entry)
                .await;

            let call_tool_name = call.tool_name.clone();
            let call_call_id = call.call_id.clone();
            let call_steps = crate::tools::worker_gate::steps_taken(&call.tool_name, &call.payload);
            let cancellation_token = ctx.cancellation_token.child_token();
            // Classify malformed JSON before dispatch, including tools supplied by extensions
            // and MCP servers whose own parse errors have different formats.
            let argument_error = ctx.step.as_ref().and_then(|_| match &call.payload {
                crate::tools::context::ToolPayload::Function { arguments }
                    if !arguments.trim().is_empty() =>
                {
                    crate::tools::handlers::parse_arguments::<serde_json::Value>(arguments).err()
                }
                _ => None,
            });
            // A call starts as it arrives, before the response completes; only its result is
            // awaited later.
            if let Some(error) = &argument_error {
                never_ran(ctx, &call, error.to_string()).await;
            }
            let tool_future: InFlightFuture<'static> = match argument_error {
                Some(error) => Box::pin(std::future::ready(Ok(NewEntry::new(
                    EntryBody::ToolResult(codex_tools::tool_result(
                        &call.call_id,
                        &call.payload,
                        ToolOutput::Text(error.to_string()),
                        Some(false),
                    )),
                )))),
                None => Box::pin(
                    ctx.tool_runtime
                        .clone()
                        .handle_tool_call(call, cancellation_token),
                ),
            };

            output.needs_follow_up = true;
            if ctx.step.is_some() {
                output.step_call = Some(StepCall::Ran {
                    steps: call_steps,
                    tool: call_tool_name,
                    call_id: call_call_id,
                });
            }
            output.tool_future = Some(tool_future);
        }
        // No tool call: convert messages/reasoning into turn items and mark them as complete.
        Ok(None) => {
            let finalized_turn_item = finalize_non_tool_response_item(
                ctx.sess.as_ref(),
                TurnItemContributorPolicy::Run(ctx.turn_store.as_ref()),
                &entry,
            )
            .await;
            let finalized_facts = finalized_turn_item
                .as_ref()
                .map(|finalized| finalized.facts.clone());
            if let Some(finalized_turn_item) = finalized_turn_item {
                if previously_active_item.is_none() {
                    ctx.sess
                        .emit_turn_item_started(
                            &ctx.step_context.turn,
                            &finalized_turn_item.turn_item,
                        )
                        .await;
                }

                ctx.sess
                    .emit_turn_item_completed(&ctx.step_context.turn, finalized_turn_item.turn_item)
                    .await;
            }
            record_completed_response_item_with_finalized_facts(
                ctx.sess.as_ref(),
                ctx.step_context.as_ref(),
                &entry,
                finalized_facts.as_ref(),
            )
            .await;

            output.last_agent_message = finalized_facts.and_then(|facts| facts.last_agent_message);
        }
        // The tool request should be answered directly (or was denied); push that response into the transcript.
        Err(FunctionCallError::RespondToModel(message)) => {
            let response = NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
                kind: ToolKind::Function,
                call_id: Some(String::new()),
                name: None,
                namespace: None,
                output: ToolOutput::Text(message),
                success: None,
            }));
            record_completed_response_item(ctx.sess.as_ref(), ctx.step_context.as_ref(), &entry)
                .await;
            ctx.sess
                .record_conversation_items(
                    &ctx.step_context.turn,
                    &ctx.step_context.settings.model_info,
                    vec![response],
                )
                .await;

            output.needs_follow_up = true;
        }
        // A fatal error occurred; surface it back into history.
        Err(FunctionCallError::Fatal(message)) => {
            return Err(CodexErr::Fatal(message));
        }
    }

    if !settled.is_empty() {
        ctx.sess
            .record_reasoning_request_event(
                codex_history::RetainedContextEvent::ReasoningRequestsSettled { call_ids: settled },
            )
            .await;
        ctx.sess.conversation.refresh_instructions().await;
    }
    // Step by step, only a reply that ends without a call is spoken: its turn decides.
    if ctx.step.is_some() {
        if let Some(text) = &output.last_agent_message
            && let Some(answer_id) = &entry.id
        {
            output.answer = Some((text.clone(), answer_id.clone()));
        }
    } else if ctx
        .sess
        .reasoning_delegation
        .owns_turn(&ctx.step_context.turn.sub_id)
        && let Some(text) = &output.last_agent_message
        && let Some(answer_id) = &entry.id
        && let Err(err) = ctx
            .sess
            .conversation
            .speak_answer(text.clone(), answer_id.clone())
            .await
    {
        tracing::warn!(%err, "could not speak reasoning's response");
    }
    Ok(output)
}

pub(crate) async fn handle_non_tool_response_item(
    sess: &Session,
    contributor_policy: TurnItemContributorPolicy<'_>,
    entry: &NewEntry,
) -> Option<TurnItem> {
    debug!(
        item_type = entry.telemetry_type(),
        item_id = entry.id.as_deref(),
        "Output item"
    );

    if matches!(entry.body, EntryBody::ToolResult(_)) {
        debug!("unexpected tool output from stream");
        return None;
    }
    let mut turn_item = parse_streamed_turn_item(entry)?;
    finalize_turn_item(sess, contributor_policy, &mut turn_item).await;
    Some(turn_item)
}

pub(crate) async fn finalize_turn_item(
    sess: &Session,
    contributor_policy: TurnItemContributorPolicy<'_>,
    turn_item: &mut TurnItem,
) {
    if let TurnItemContributorPolicy::Run(turn_store) = contributor_policy {
        apply_turn_item_contributors(sess, turn_store, turn_item).await;
    }
    if let TurnItem::AgentMessage(agent_message) = &mut *turn_item {
        let combined = agent_message
            .content
            .iter()
            .map(|entry| match entry {
                codex_protocol::items::AgentMessageContent::Text { text } => text.as_str(),
            })
            .collect::<String>();
        let (stripped, memory_citation) =
            strip_hidden_assistant_markup_and_parse_memory_citation(&combined);
        agent_message.content =
            vec![codex_protocol::items::AgentMessageContent::Text { text: stripped }];
        if agent_message.memory_citation.is_none() {
            agent_message.memory_citation = memory_citation;
        }
    }
}

/// An assistant message's text without hidden markup, when it has any.
pub(crate) fn last_assistant_message_from_body(body: &EntryBody) -> Option<String> {
    if let Some(combined) = raw_assistant_text(body) {
        if combined.is_empty() {
            return None;
        }
        let stripped = strip_hidden_assistant_markup(&combined);
        if stripped.trim().is_empty() {
            return None;
        }
        return Some(stripped);
    }
    None
}

#[cfg(test)]
#[path = "stream_events_utils_tests.rs"]
mod tests;
