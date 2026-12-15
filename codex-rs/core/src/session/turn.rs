use std::collections::HashMap;
use std::collections::HashSet;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::client::ModelClientSession;
use crate::client_common::Prompt;
use crate::client_common::ResponseEvent;
use crate::compact::InitialContextInjection;
use crate::compact::run_inline_auto_compact_task;
use crate::compact_remote::run_inline_remote_auto_compact_task;
use crate::compact_remote_v2::run_inline_remote_auto_compact_task as run_inline_remote_auto_compact_task_v2;
use crate::context::ContextualUserFragment;
use crate::environment_selection::TurnEnvironmentSnapshot;
use crate::mentions::collect_explicit_plugin_mentions;
use crate::mentions::collect_tool_mentions_from_messages;
use crate::plugins::build_plugin_injections;
use crate::request_diagnostic_tags;
use crate::responses_metadata::CodexResponsesMetadata;
use crate::responses_metadata::CodexResponsesRequestKind;
use crate::responses_retry::ResponsesStreamRequest;
use crate::responses_retry::ResponsesStreamRetryState;
use crate::responses_retry::handle_response_stream_error;
use crate::session::PreviousTurnSettings;
use crate::session::TurnInput;
use crate::session::record_inputs;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::thinking_steps::StepKind;
use crate::session::thinking_steps::StepOutcome;
use crate::session::thinking_steps::StepPolicy;
use crate::session::thinking_steps::ThinkingSteps;
use crate::session::thinking_steps::ToolEnd;
use crate::session::turn_context::TurnContext;
use crate::skills::emit_explicit_skill_invocations;
use crate::stream_events_utils::HandleOutputCtx;
use crate::stream_events_utils::InFlightFuture;
use crate::stream_events_utils::StepAdmission;
use crate::stream_events_utils::StepCall;
use crate::stream_events_utils::TurnItemContributorPolicy;
use crate::stream_events_utils::handle_non_tool_response_item;
use crate::stream_events_utils::handle_output_item_done;
use crate::stream_events_utils::last_assistant_message_from_body;
use crate::stream_events_utils::mark_thread_memory_mode_polluted_if_external_entry;
use crate::stream_events_utils::raw_assistant_text;
use crate::tasks::emit_compact_metric;
use crate::tools::ToolRouter;
use crate::tools::context::SharedTurnDiffTracker;
use crate::tools::parallel::ToolCallRuntime;
use crate::tools::registry::ToolArgumentDiffConsumer;
use crate::tools::spec_plan::build_tool_router;
use crate::turn_diff_tracker::TurnDiffTracker;
use crate::turn_timing::record_turn_ttft_metric;
use crate::util::error_or_panic;
use codex_async_utils::OrCancelExt;
use codex_extension_api::ExtensionData;
use codex_extension_api::TurnInputContext;
use codex_extension_api::TurnInputEnvironment;
use codex_features::Feature;
use codex_file_system::FindUpErrorPolicy;
use codex_file_system::find_nearest_ancestor_with_markers;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::HostedToolEntry;
use codex_history::entry::HostedToolKind;
use codex_history::entry::NewEntry;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_model_provider::RemoteCompactionSupport;
use codex_protocol::config_types::AutoCompactTokenLimitScope;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::items::TurnItem;
use codex_protocol::models::BaseInstructions;
use codex_protocol::openai_models::ModelMessages;
use codex_protocol::protocol::AgentMessageContentDeltaEvent;
use codex_protocol::protocol::AgentReasoningSectionBreakEvent;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::ErrorEvent;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ReasoningContentDeltaEvent;
use codex_protocol::protocol::ReasoningRawContentDeltaEvent;
use codex_protocol::protocol::TurnDiffEvent;
use codex_protocol::protocol::WarningEvent;
use codex_protocol::tool_call::ToolResultEntry;
use codex_protocol::user_input::UserInput;
use codex_skills::collect_explicit_skill_mentions;
use codex_skills_extension::HostSkillPrompts;
use codex_skills_extension::InjectedHostSkillPrompts;
use codex_thread_store::PersistContext;
use codex_tools::ToolName;
use codex_turn_facts::CompactionPhase;
use codex_turn_facts::CompactionReason;
use codex_utils_path_uri::PathUri;
use codex_utils_stream_parser::AssistantTextChunk;
use codex_utils_stream_parser::AssistantTextStreamParser;
use futures::prelude::*;
use futures::stream::FuturesOrdered;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use tracing::error;
use tracing::field;
use tracing::info;
use tracing::instrument;
use tracing::trace;
use tracing::trace_span;
use tracing::warn;

const POST_SAMPLING_TOKEN_ESTIMATE_TARGET: &str = "codex_core::post_sampling_token_estimate";

/// Explicit MCP startup requirements retained across restarts within one user turn.
#[derive(Default)]
pub(crate) struct McpStartupRequirements {
    required_servers: Vec<String>,
    required_plugins: HashSet<String>,
}

/// Takes initial turn input and runs a loop where, at each sampling request,
/// the model replies with either:
///
/// - requested function calls
/// - an assistant message
///
/// While it is possible for the model to return multiple of these items in a
/// single sampling request, in practice, we generally one item per sampling request:
///
/// - If the model requests a function call, we execute it and send the output
///   back to the model in the next sampling request.
/// - If the model sends only an assistant message, we record it in the
///   conversation history and consider the turn complete.
///
pub(crate) async fn run_turn(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    input: Vec<TurnInput>,
    mcp_startup_requirements: &mut McpStartupRequirements,
    prewarmed_client_session: Option<ModelClientSession>,
    cancellation_token: CancellationToken,
) -> CodexResult<Option<String>> {
    let mut client_session =
        prewarmed_client_session.unwrap_or_else(|| sess.services.model_client.new_session());
    // TODO(ccunningham): Pre-turn compaction runs before context updates and the
    // new user message are recorded. Estimate pending incoming items (context
    // diffs/full reinjection + user input) and trigger compaction preemptively
    // when they would push the thread over the compaction threshold.
    if let Err(err) = run_pre_sampling_compact(
        &sess,
        &turn_context,
        &mut client_session,
        &cancellation_token,
    )
    .await
    {
        // Compaction runs before the new input is recorded, so preserve it on every failure.
        record_inputs(
            &sess,
            &turn_context,
            &turn_context.capture_current_model_info(),
            &input,
            PersistContext::Standard,
        )
        .await;
        if matches!(err.details(), CodexErrorDetails::TurnAborted) {
            return Err(err);
        }
        if matches!(err.details(), CodexErrorDetails::ToolCollision(_)) {
            return Err(err);
        }
        let error = err.to_codex_protocol_error();
        sess.emit_turn_error_lifecycle(turn_context.as_ref(), error.clone())
            .await;
        // Publish the failure only after the prompt is recorded, so clients cannot react to
        // an error by steering follow-up input into a turn still preserving its prompt.
        let message_prefix = match turn_context.provider.capabilities().remote_compaction {
            RemoteCompactionSupport::V2 => Some("Error running remote compact task".to_string()),
            RemoteCompactionSupport::Unsupported => None,
        };
        sess.send_event(
            turn_context.as_ref(),
            EventMsg::Error(err.to_error_event(message_prefix)),
        )
        .await;
        error!("Failed to run pre-sampling compact");
        return Ok(None);
    }

    let user_input = turn_user_input(&input);
    let McpStartupRequirements {
        required_servers,
        required_plugins,
    } = mcp_startup_requirements;
    required_plugins.extend(crate::plugins::collect_explicit_plugin_ids(&user_input));
    let (input_required_servers, mentioned_plugins) =
        match required_mcp_servers_for_input(&sess, turn_context.as_ref(), &user_input)
            .or_cancel(&cancellation_token)
            .await
        {
            Ok(requirements) => requirements,
            Err(err) => {
                record_inputs(
                    &sess,
                    &turn_context,
                    &turn_context.capture_current_model_info(),
                    &input,
                    PersistContext::Standard,
                )
                .await;
                return Err(err.into());
            }
        };

    required_servers.extend(input_required_servers);
    required_servers.sort_unstable();
    required_servers.dedup();

    // run_turn owns the step used to seed context and make the first sampling request.
    let first_step_context = match sess
        .capture_step_context_with_required_mcp_servers(
            Arc::clone(&turn_context),
            &cancellation_token,
            required_servers,
            required_plugins,
        )
        .await
    {
        Ok(step_context) => step_context,
        Err(err) if matches!(err.details(), CodexErrorDetails::TurnAborted) => {
            record_inputs(
                &sess,
                &turn_context,
                &turn_context.capture_current_model_info(),
                &input,
                PersistContext::Standard,
            )
            .await;
            return Err(err);
        }
        Err(err) => return Err(err),
    };
    // Keep the exact model-visible state used by this turn and its inline compactions.
    let (world_state, display_roots) = tokio::join!(
        sess.record_context_updates_and_set_reference_context_item(first_step_context.as_ref()),
        async {
            if first_step_context
                .turn
                .config
                .features
                .enabled(Feature::CwdRelativeTurnDiffs)
            {
                first_step_context
                    .environments
                    .turn_environments()
                    .map(|environment| {
                        (
                            environment.selection().environment_id,
                            environment.cwd().clone(),
                        )
                    })
                    .collect()
            } else {
                turn_diff_display_roots(first_step_context.as_ref()).await
            }
        },
    );
    let mut world_state = world_state?;

    let Some(injection_items) = build_skills_and_plugins(
        &sess,
        first_step_context.as_ref(),
        &user_input,
        &mentioned_plugins,
        &cancellation_token,
    )
    .await
    else {
        return Ok(None);
    };

    let mut can_drain_pending_input = input.is_empty();
    record_inputs(
        &sess,
        &turn_context,
        &first_step_context.settings.model_info,
        &input,
        PersistContext::TurnStart,
    )
    .await;

    // Prewarm using the finalized turn tools and permissions.
    {
        let mut state = sess.state.lock().await;
        if state.shell_snapshot_prewarm.is_none() {
            state.shell_snapshot_prewarm =
                sess.prewarm_shell_snapshots(first_step_context.as_ref());
        }
    }

    sess.set_previous_turn_settings(Some(PreviousTurnSettings {
        model: turn_context.model_info().slug.clone(),
        comp_hash: turn_context.model_info().comp_hash.clone(),
        realtime_active: Some(turn_context.realtime_active),
    }))
    .await;
    for entry in injection_items {
        sess.record_conversation_items(
            &turn_context,
            &first_step_context.settings.model_info,
            vec![entry],
        )
        .await;
    }

    let mut last_agent_message: Option<String> = None;
    // Slow thinking and a background agent's task take the turn step by step; with the full tool
    // set the turn loops freely.
    let mut thinking_steps = match crate::tools::thinking_modes::ThinkingMode::of(&turn_context) {
        Some(crate::tools::thinking_modes::ThinkingMode::Slow) => Some(ThinkingSteps::new()),
        // A task's later turn (after the user answered it) goes on with the steps it has left.
        Some(crate::tools::thinking_modes::ThinkingMode::Worker(profile)) => {
            let taken = sess.state.lock().await.worker_task.steps_taken;
            let max_steps = turn_context
                .config
                .worker_max_steps
                .unwrap_or(SLOW_THINKING_WORKER_STEPS);
            if taken >= max_steps {
                return Ok(None);
            }
            Some(ThinkingSteps::continuing(
                StepPolicy::Worker {
                    max_steps,
                    finish: profile.result_tool(),
                },
                taken,
            ))
        }
        _ => None,
    };
    // Although from the perspective of codex.rs, TurnDiffTracker has the lifecycle of a Task which contains
    // many turns, from the perspective of the user, it is a single turn.
    let turn_diff_tracker = Arc::new(tokio::sync::Mutex::new(
        TurnDiffTracker::with_environment_display_roots(display_roots),
    ));

    // `ModelClientSession` is turn-scoped and caches WebSocket + sticky routing state, so we reuse
    // one instance across retries within this turn.
    // Pending input is drained into history before building the next model request.
    // However, we defer that drain until after sampling in two cases:
    // 1. At the start of a turn, so the fresh turn input in `input` gets sampled first.
    // 2. After auto-compact, when model/tool continuation needs to resume before any steer.

    let mut next_step_context = Some(first_step_context);
    loop {
        // A background agent's task the user paused takes its next step only once they resume
        // it; a stop still ends the turn.
        if thinking_steps
            .as_ref()
            .is_some_and(|steps| matches!(steps.policy(), StepPolicy::Worker { .. }))
        {
            wait_while_paused(&sess)
                .or_cancel(&cancellation_token)
                .await?;
        }
        // Note that pending_input would be something like a message the user
        // submitted through the UI while the model was running. Though the UI
        // may support this, the model might not.
        let pending_input = if can_drain_pending_input {
            sess.input_queue.get_pending_input(&sess.active_turn).await
        } else {
            Vec::new()
        };

        record_inputs(
            &sess,
            &turn_context,
            &turn_context.capture_current_model_info(),
            &pending_input,
            PersistContext::Standard,
        )
        .await;

        let window_id = sess.current_window_id().await;
        super::rollout_budget::maybe_record_reminder(
            sess.as_ref(),
            turn_context.as_ref(),
            &window_id,
        )
        .await;

        // Capture once so context, advertised tools, and tool calls share one request view.
        let step_context = match next_step_context.take() {
            Some(step_context) if pending_input.is_empty() => step_context,
            None if pending_input.is_empty() => {
                sess.capture_step_context_with_required_mcp_servers(
                    Arc::clone(&turn_context),
                    &cancellation_token,
                    required_servers,
                    required_plugins,
                )
                .await?
            }
            Some(_) | None => {
                let pending_user_input = turn_user_input(&pending_input);
                {
                    required_plugins.extend(crate::plugins::collect_explicit_plugin_ids(
                        &pending_user_input,
                    ));
                }
                let (pending_required_servers, _) = required_mcp_servers_for_input(
                    &sess,
                    turn_context.as_ref(),
                    &pending_user_input,
                )
                .or_cancel(&cancellation_token)
                .await?;
                required_servers.extend(pending_required_servers);
                required_servers.sort_unstable();
                required_servers.dedup();
                sess.capture_step_context_with_required_mcp_servers(
                    Arc::clone(&turn_context),
                    &cancellation_token,
                    required_servers,
                    required_plugins,
                )
                .await?
            }
        };
        let sampling_request_result: CodexResult<_> = async {
            super::time_reminder::maybe_record_current_time_reminder(
                sess.as_ref(),
                turn_context.as_ref(),
                &window_id,
            )
            .await?;

            world_state = sess
                .record_step_world_state_if_changed(&world_state, step_context.as_ref())
                .await?;

            // Keep the override after accepted input so ordinary turn rollback removes it too.
            sess.record_reasoning_effort_override(step_context.as_ref())
                .await;

            // A delegated inference's request sees every hand-over made so far.
            sess.reasoning_delegation
                .begin_sampling(&turn_context.sub_id);

            // Construct the input that we will send to the model.
            let sampling_request_input: Vec<ConversationEntry> = async {
                sess.clone_history().await.for_prompt(
                    &step_context.settings.model_info.input_modalities,
                    &crate::history_entries::step_origin(&step_context),
                )
            }
            .instrument(trace_span!("run_turn.prepare_sampling_request_input"))
            .await;

            let responses_metadata = sess
                .responses_metadata(step_context.as_ref(), CodexResponsesRequestKind::Turn)
                .await;
            run_sampling_request(
                Arc::clone(&sess),
                Arc::clone(&step_context),
                Arc::clone(&turn_context.extension_data),
                Arc::clone(&turn_diff_tracker),
                &mut client_session,
                &responses_metadata,
                sampling_request_input,
                thinking_steps.as_ref(),
                cancellation_token.child_token(),
            )
            .await
        }
        .await;
        match sampling_request_result {
            Ok((sampling_request_output, _sampling_request_input)) => {
                let SamplingRequestResult {
                    needs_follow_up: model_needs_follow_up,
                    last_agent_message: sampling_request_last_agent_message,
                    step_calls,
                    answer,
                    tool_results,
                } = sampling_request_output;
                let final_worker_step = thinking_steps
                    .as_ref()
                    .is_some_and(|steps| matches!(steps.kind(), StepKind::Finish(_)));
                // An explanation drawn as it is spoken is the turn's answer.
                let mut sketch_answer = None;
                // Step by step, the step's outcome decides whether the turn goes on.
                let model_needs_follow_up = match thinking_steps.as_mut() {
                    Some(steps) => {
                        let outcome = step_outcome(&step_calls, &tool_results);
                        // Ending quietly answers the request voice handed over.
                        if let StepOutcome::Ran {
                            tool,
                            end: ToolEnd::Succeeded,
                        } = &outcome
                            && [
                                codex_voice::REMAIN_SILENT_TOOL_NAME,
                                codex_voice::WAIT_FOR_USER_TOOL_NAME,
                            ]
                            .contains(&tool.name.as_str())
                        {
                            let answered = sess
                                .reasoning_delegation
                                .answered_requests(&turn_context.sub_id);
                            sess.conversation.thinking_ended_quietly(&answered);
                        }
                        if matches!(
                            &outcome,
                            StepOutcome::Ran { tool, end: ToolEnd::Succeeded }
                                if tool.name == codex_sketch::TOOL_NAME
                        ) {
                            sketch_answer =
                                super::sketch_answer::give_sketch_answer(&sess, &step_context)
                                    .await;
                        }
                        let (answered, refused) = match outcome {
                            StepOutcome::NoToolRan { refused } => (!refused, refused),
                            StepOutcome::Ran { .. } => (false, false),
                        };
                        // Each step of a driver batch is one of the task's steps.
                        if let Some(batch) = step_calls.iter().find_map(|call| match call {
                            StepCall::Ran { steps, .. } => Some(*steps),
                            StepCall::Refused => None,
                        }) {
                            steps.count_batch(batch);
                        }
                        let goes_on = steps.advance(outcome);
                        // The words that end the turn are spoken: an answer without a call, or
                        // those of a step whose refused call ended it.
                        if (answered || (refused && !goes_on))
                            && let Some((text, answer_id)) = answer
                            && sess.reasoning_delegation.owns_turn(&turn_context.sub_id)
                            && let Err(err) = sess.conversation.speak_answer(text, answer_id).await
                        {
                            tracing::warn!(%err, "could not speak reasoning's response");
                        }
                        if matches!(steps.policy(), StepPolicy::Worker { .. }) {
                            sess.state.lock().await.worker_task.steps_taken = steps.taken();
                        }
                        goes_on
                    }
                    None => model_needs_follow_up,
                };
                can_drain_pending_input = true;
                let (has_pending_input, token_status) = async {
                    let has_pending_input =
                        sess.input_queue.has_pending_input(&sess.active_turn).await;
                    let token_status = super::context_window::context_window_token_status(
                        sess.as_ref(),
                        turn_context.as_ref(),
                    )
                    .await;
                    (has_pending_input, token_status)
                }
                .instrument(trace_span!("run_turn.collect_post_sampling_state"))
                .await;
                // Steering cannot add another request after the worker's final step.
                let needs_follow_up =
                    !final_worker_step && (model_needs_follow_up || has_pending_input);
                // New input from the user is a new request, with steps of its own; steering a
                // background agent's task keeps the task's budget.
                if has_pending_input
                    && let Some(steps) = thinking_steps.as_mut()
                    && steps.policy() == StepPolicy::Thinking
                {
                    *steps = ThinkingSteps::new();
                }
                let token_limit_reached = token_status.token_limit_reached;

                trace!(
                    turn_id = %turn_context.sub_id,
                    total_usage_tokens = token_status.active_context_tokens,
                    auto_compact_scope_tokens = token_status.auto_compact_scope_tokens,
                    auto_compact_scope_limit = ?token_status.auto_compact_scope_limit,
                    auto_compact_limit_scope = ?turn_context.config.model_auto_compact_token_limit_scope,
                    auto_compact_window_prefill_tokens = ?token_status.auto_compact_window_prefill_tokens,
                    full_context_window_limit = ?token_status.full_context_window_limit,
                    full_context_window_limit_reached = token_status.full_context_window_limit_reached,
                    token_limit_reached,
                    model_needs_follow_up,
                    has_pending_input,
                    needs_follow_up,
                    "post sampling token usage"
                );
                if tracing::event_enabled!(
                    target: POST_SAMPLING_TOKEN_ESTIMATE_TARGET,
                    tracing::Level::TRACE,
                    turn_id,
                    estimated_token_count,
                    message
                ) {
                    let estimated_token_count =
                        sess.get_estimated_token_count(turn_context.as_ref()).await;
                    trace!(
                        target: POST_SAMPLING_TOKEN_ESTIMATE_TARGET,
                        turn_id = %turn_context.sub_id,
                        estimated_token_count = ?estimated_token_count,
                        "post sampling token estimate"
                    );
                }

                let should_roll_over = needs_follow_up
                    && (sess.take_new_context_window_request().await || token_limit_reached);
                let allow_auto_compact_fallback = !should_roll_over && !token_limit_reached;
                super::token_budget::maybe_record(
                    sess.as_ref(),
                    turn_context.as_ref(),
                    token_status.base_window_tokens_remaining,
                    allow_auto_compact_fallback,
                )
                .await;

                // as long as compaction works well in getting us way below the token limit, we shouldn't worry about being in an infinite loop.
                if should_roll_over {
                    if let Err(err) = run_auto_compact(
                        &sess,
                        Arc::clone(&step_context),
                        /*fallback_step_context*/ None,
                        &mut client_session,
                        InitialContextInjection::BeforeLastUserMessage {
                            world_state: Arc::clone(&world_state),
                            step_context: Arc::clone(&step_context),
                        },
                        CompactionReason::ContextLimit,
                        CompactionPhase::MidTurn,
                    )
                    .await
                    {
                        if matches!(err.details(), CodexErrorDetails::TurnAborted) {
                            return Err(err);
                        }
                        let error = err.to_codex_protocol_error();
                        sess.emit_turn_error_lifecycle(turn_context.as_ref(), error.clone())
                            .await;
                        return Ok(None);
                    }
                    can_drain_pending_input = !model_needs_follow_up;
                    continue;
                }

                if !needs_follow_up {
                    last_agent_message = sketch_answer.or(sampling_request_last_agent_message);

                    break;
                }
                continue;
            }
            Err(err) if matches!(err.details(), CodexErrorDetails::TurnAborted) => {
                return Err(err);
            }
            Err(codex_error)
                if matches!(
                    codex_error.details(),
                    CodexErrorDetails::InvalidImageRequest()
                ) =>
            {
                let error = CodexErrorInfo::BadRequest;
                sess.emit_turn_error_lifecycle(turn_context.as_ref(), error.clone())
                    .await;
                let event = EventMsg::Error(ErrorEvent {
                    misalignment: None,
                    message: "Invalid image in your last message. Please remove it and try again."
                        .to_string(),
                    codex_error_info: Some(error),
                });
                sess.send_event(&turn_context, event).await;
                break;
            }
            Err(e) => {
                info!("Turn error: {e:#}");
                let error = e.to_codex_protocol_error();
                sess.emit_turn_error_lifecycle(turn_context.as_ref(), error.clone())
                    .await;
                let event = EventMsg::Error(e.to_error_event(/*message_prefix*/ None));
                sess.send_event(&turn_context, event).await;
                // let the user continue the conversation
                break;
            }
        }
    }

    Ok(last_agent_message)
}

#[instrument(level = "trace", skip_all)]
async fn turn_diff_display_roots(step_context: &StepContext) -> Vec<(String, PathUri)> {
    let mut display_roots = Vec::new();
    for turn_environment in step_context.environments.turn_environments() {
        let cwd = turn_environment.cwd();
        // A turn cwd is expected to be a directory. If it is a file, the failed `<cwd>/.git` probe
        // is ignored and ancestor search continues from its parent.
        let root = find_nearest_ancestor_with_markers(
            turn_environment.environment.get_filesystem().as_ref(),
            cwd,
            vec![".git".to_string()],
            FindUpErrorPolicy::Ignore,
            /*sandbox*/ None,
        )
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| cwd.clone());
        display_roots.push((turn_environment.selection.environment_id.clone(), root));
    }
    display_roots
}

fn turn_user_input(input: &[TurnInput]) -> Vec<UserInput> {
    input
        .iter()
        .filter_map(|item| match item {
            TurnInput::UserInput { content, .. } => Some(content.as_slice()),
            TurnInput::Entry(_) | TurnInput::FunctionCallOutput(_) => None,
        })
        .flatten()
        .cloned()
        .collect()
}

async fn required_mcp_servers_for_input(
    sess: &Arc<Session>,
    turn_context: &TurnContext,
    user_input: &[UserInput],
) -> (Vec<String>, Vec<crate::plugins::PluginCapabilitySummary>) {
    // Refresh configured integrations before resolving explicit plugin mentions.
    sess.refresh_mcp_if_dirty().await;
    let loaded_plugins = sess
        .services
        .plugins_manager
        .plugins_for_config(&turn_context.config.plugins_config_input())
        .await;
    let mentioned_plugins =
        collect_explicit_plugin_mentions(user_input, loaded_plugins.capability_summaries());
    let mut required_servers = mentioned_plugins
        .iter()
        .flat_map(|plugin| plugin.mcp_server_names.iter().cloned())
        .collect::<HashSet<_>>();

    let messages = user_input
        .iter()
        .filter_map(|input| match input {
            UserInput::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mentions = collect_tool_mentions_from_messages(&messages);
    let paths = user_input
        .iter()
        .filter_map(|input| match input {
            UserInput::Mention { path, .. } => Some(path.clone()),
            _ => None,
        })
        .chain(mentions.paths);
    required_servers.extend(paths.filter_map(|path| {
        path.strip_prefix("mcp://")
            .filter(|server| !server.is_empty())
            .map(str::to_string)
    }));

    let skills_snapshot = turn_context.skills_snapshot();
    let skills_outcome = skills_snapshot.outcome();
    let mentioned_skills = collect_explicit_skill_mentions(user_input, skills_outcome);
    for skill in mentioned_skills {
        if let Some(dependencies) = skill.dependencies {
            required_servers.extend(
                dependencies
                    .tools
                    .into_iter()
                    .filter(|tool| tool.r#type.eq_ignore_ascii_case("mcp"))
                    .map(|tool| tool.value),
            );
        }
        if let Some(plugin_id) = skill.plugin_id.as_deref()
            && let Some(plugin) = loaded_plugins
                .capability_summaries()
                .iter()
                .find(|plugin| plugin.config_name == plugin_id)
        {
            required_servers.extend(plugin.mcp_server_names.iter().cloned());
        }
    }

    (required_servers.into_iter().collect(), mentioned_plugins)
}

#[instrument(level = "trace", skip_all)]
async fn build_skills_and_plugins(
    sess: &Arc<Session>,
    step_context: &StepContext,
    user_input: &[UserInput],
    mentioned_plugins: &[crate::plugins::PluginCapabilitySummary],
    cancellation_token: &CancellationToken,
) -> Option<Vec<NewEntry>> {
    let turn_context = step_context.turn.as_ref();
    let mcp_tools = if !mentioned_plugins.is_empty() {
        // Plugin mentions need raw MCP/app inventory even when app tools
        // are normally hidden so we can describe the plugin's currently
        // usable capabilities for this turn.
        step_context.mcp.tools()
    } else {
        &[]
    };
    let skills_snapshot = turn_context.skills_snapshot();
    let skills_outcome = skills_snapshot.outcome();
    let extension_injection_items =
        build_extension_turn_input_items(sess, step_context, user_input, cancellation_token)
            .await?;
    let mentioned_skills = collect_explicit_skill_mentions(user_input, skills_outcome);

    let injected_host_skill_prompts = turn_context
        .extension_data
        .get::<InjectedHostSkillPrompts>();
    let HostSkillPrompts {
        fragments,
        injected: injected_host_skills,
        warnings: host_skill_warnings,
    } = skills_snapshot.load_skill_prompts(&mentioned_skills).await;
    emit_explicit_skill_invocations(sess, turn_context, &mentioned_skills, &injected_host_skills)
        .await;
    for message in host_skill_warnings {
        sess.send_event(turn_context, EventMsg::Warning(WarningEvent { message }))
            .await;
    }
    let skill_items = fragments
        .into_iter()
        .map(ContextualUserFragment::into_boxed_entry)
        .collect::<Vec<_>>();
    let plugin_items = build_plugin_injections(mentioned_plugins, mcp_tools);

    let mut injection_items = match injected_host_skill_prompts {
        Some(injected_host_skill_prompts) => skill_items
            .into_iter()
            .zip(injected_host_skills.iter())
            .filter_map(|(item, skill)| {
                (!injected_host_skill_prompts
                    .contains_path(&skill.path_to_skills_md.to_string_lossy()))
                .then_some(item)
            })
            .collect(),
        None => skill_items,
    };
    injection_items.extend(plugin_items);
    injection_items.extend(extension_injection_items);
    Some(injection_items)
}

#[tracing::instrument(
    level = "trace",
    skip_all,
    fields(user_input_count = user_input.len())
)]
async fn build_extension_turn_input_items(
    sess: &Arc<Session>,
    step_context: &StepContext,
    user_input: &[UserInput],
    cancellation_token: &CancellationToken,
) -> Option<Vec<NewEntry>> {
    let turn_context = step_context.turn.as_ref();
    let contributors = sess.services.extensions.turn_input_contributors().to_vec();
    if contributors.is_empty() {
        return Some(Vec::new());
    }

    let environments = step_context
        .environments
        .turn_environments()
        .enumerate()
        .map(|(index, environment)| TurnInputEnvironment {
            _lifetime: PhantomData,
            environment_id: environment.selection.environment_id.clone(),
            cwd: environment.cwd().clone(),
            is_primary: index == 0,
        })
        .collect::<Vec<_>>();

    let input = TurnInputContext {
        turn_id: turn_context.sub_id.to_string(),
        user_input: user_input.to_vec(),
        environments,
    };
    let extension_metrics =
        super::extension_metrics::from_session_telemetry(turn_context.session_telemetry.clone());

    let mut items = Vec::new();
    for contributor in contributors {
        let contributed_fragments = contributor
            .contribute(
                input.clone(),
                Some(Arc::clone(&extension_metrics)),
                &sess.services.session_extension_data,
                &sess.services.thread_extension_data,
                turn_context.extension_data.as_ref(),
            )
            .or_cancel(cancellation_token)
            .await
            .ok()?;
        items.extend(
            contributed_fragments
                .into_iter()
                .map(ContextualUserFragment::into_boxed_entry),
        );
    }

    Some(items)
}

#[instrument(level = "trace", skip_all)]
async fn run_pre_sampling_compact(
    sess: &Arc<Session>,
    turn_context: &Arc<TurnContext>,
    client_session: &mut ModelClientSession,
    cancellation_token: &CancellationToken,
) -> CodexResult<()> {
    maybe_run_previous_model_inline_compact(sess, turn_context, client_session, cancellation_token)
        .await?;
    let token_status =
        super::context_window::context_window_token_status(sess.as_ref(), turn_context.as_ref())
            .await;
    // Compact if the configured auto-compaction budget or usable context window is exhausted.
    if token_status.token_limit_reached {
        // Pre-turn compaction runs before run_turn creates the normal sampling step.
        let step_context = sess
            .capture_step_context(Arc::clone(turn_context), cancellation_token)
            .await?;
        run_auto_compact(
            sess,
            step_context,
            /*fallback_step_context*/ None,
            client_session,
            InitialContextInjection::DoNotInject,
            CompactionReason::ContextLimit,
            CompactionPhase::PreTurn,
        )
        .await?;
    }
    Ok(())
}

/// Returns true only when both turns declare compaction compatibility hashes and they differ.
/// A missing hash does not provide enough information to trigger compaction.
fn comp_hash_changed(previous: Option<&str>, current: Option<&str>) -> bool {
    previous
        .zip(current)
        .is_some_and(|(previous, current)| previous != current)
}

/// The current model's step, for compaction to fall back to when the previous model's fails.
async fn capture_current_model_fallback_step_context(
    sess: &Arc<Session>,
    turn_context: &Arc<TurnContext>,
    previous_turn_context: &TurnContext,
    cancellation_token: &CancellationToken,
) -> CodexResult<Option<Arc<StepContext>>> {
    // JT signs in with an API key, which the fallback supports.
    let signed_in = turn_context.provider.auth().await.is_some();
    if !signed_in
        || !turn_context.provider.info().is_openai()
        || previous_turn_context.model_info().slug == turn_context.model_info().slug
    {
        return Ok(None);
    }
    sess.capture_speculative_step_context(Arc::clone(turn_context), cancellation_token)
        .await
        .map(Some)
}

/// Runs pre-sampling compaction against the previous model when its compaction compatibility
/// hash changed or when switching to a smaller context-window model.
///
/// A previous model that has left JT's catalog cannot run: on a hash change the current model
/// compacts in its place, as it would after the previous model's compaction failed, and its
/// unknown context window is not compared.
///
/// Returns `Err(_)` only when compaction was attempted and failed.
async fn maybe_run_previous_model_inline_compact(
    sess: &Arc<Session>,
    turn_context: &Arc<TurnContext>,
    client_session: &mut ModelClientSession,
    cancellation_token: &CancellationToken,
) -> CodexResult<()> {
    let Some(previous_turn_settings) = sess.previous_turn_settings().await else {
        return Ok(());
    };
    let should_compact_for_comp_hash_change = comp_hash_changed(
        previous_turn_settings.comp_hash.as_deref(),
        turn_context.model_info().comp_hash.as_deref(),
    );
    let previous_model = previous_turn_settings.model;
    if !should_compact_for_comp_hash_change && previous_model == turn_context.model_info().slug {
        return Ok(());
    }
    let previous_model_turn_context = match turn_context
        .with_model(previous_model.clone(), &sess.services.models_manager)
        .await
    {
        Ok(previous_model_turn_context) => Arc::new(previous_model_turn_context),
        Err(err) => {
            warn!("the previous model cannot compact: {err}");
            if should_compact_for_comp_hash_change {
                let step_context = sess
                    .capture_step_context(Arc::clone(turn_context), cancellation_token)
                    .await?;
                run_auto_compact(
                    sess,
                    step_context,
                    /*fallback_step_context*/ None,
                    client_session,
                    InitialContextInjection::DoNotInject,
                    CompactionReason::CompHashChanged,
                    CompactionPhase::PreTurn,
                )
                .await?;
            }
            return Ok(());
        }
    };

    if should_compact_for_comp_hash_change {
        let step_context = sess
            .capture_step_context(Arc::clone(&previous_model_turn_context), cancellation_token)
            .await?;
        let fallback_step_context = capture_current_model_fallback_step_context(
            sess,
            turn_context,
            &previous_model_turn_context,
            cancellation_token,
        )
        .await?;
        run_auto_compact(
            sess,
            step_context,
            fallback_step_context,
            client_session,
            InitialContextInjection::DoNotInject,
            CompactionReason::CompHashChanged,
            CompactionPhase::PreTurn,
        )
        .await?;
        return Ok(());
    }

    let Some(old_context_window) = previous_model_turn_context.model_context_window() else {
        return Ok(());
    };
    let Some(new_context_window) = turn_context.model_context_window() else {
        return Ok(());
    };
    let active_context_tokens = sess.get_total_token_usage().await;
    let previous_model_limit_reached = match turn_context
        .config
        .model_auto_compact_token_limit_scope
    {
        AutoCompactTokenLimitScope::Total => {
            let new_auto_compact_limit = turn_context
                .model_info()
                .auto_compact_token_limit()
                .unwrap_or(i64::MAX);
            active_context_tokens > new_auto_compact_limit
                || active_context_tokens >= new_context_window
        }
        AutoCompactTokenLimitScope::BodyAfterPrefix => active_context_tokens >= new_context_window,
    };
    let should_run = previous_model_limit_reached
        && previous_model_turn_context.model_info().slug != turn_context.model_info().slug
        && old_context_window > new_context_window;
    if should_run {
        let step_context = sess
            .capture_step_context(Arc::clone(&previous_model_turn_context), cancellation_token)
            .await?;
        let fallback_step_context = capture_current_model_fallback_step_context(
            sess,
            turn_context,
            &previous_model_turn_context,
            cancellation_token,
        )
        .await?;
        run_auto_compact(
            sess,
            step_context,
            fallback_step_context,
            client_session,
            InitialContextInjection::DoNotInject,
            CompactionReason::ModelDownshift,
            CompactionPhase::PreTurn,
        )
        .await?;
    }
    Ok(())
}

#[instrument(
    level = "trace",
    skip_all,
    fields(reason = ?reason, phase = ?phase)
)]
async fn run_auto_compact(
    sess: &Arc<Session>,
    step_context: Arc<StepContext>,
    fallback_step_context: Option<Arc<StepContext>>,
    client_session: &mut ModelClientSession,
    initial_context_injection: InitialContextInjection,
    reason: CompactionReason,
    phase: CompactionPhase,
) -> CodexResult<()> {
    let turn_context = &step_context.turn;
    let _profile_guard = turn_context.turn_timing_state.begin_compaction();
    if turn_context.config.features.enabled(Feature::TokenBudget) {
        // Compaction is the reset request, so force a new context window
        // instead of consuming a pending `new_context` tool request.
        crate::compact_token_budget::run_inline_auto_compact_task(
            Arc::clone(sess),
            step_context,
            initial_context_injection,
        )
        .await?;
        return Ok(());
    }

    match turn_context.provider.capabilities().remote_compaction {
        RemoteCompactionSupport::V2
            if turn_context
                .config
                .features
                .enabled(Feature::RemoteCompactionV2) =>
        {
            emit_compact_metric(
                &sess.services.session_telemetry,
                "remote_v2",
                /*manual*/ false,
            );
            run_inline_remote_auto_compact_task_v2(
                Arc::clone(sess),
                step_context,
                fallback_step_context,
                client_session,
                initial_context_injection,
                reason,
                phase,
            )
            .await?;
        }
        RemoteCompactionSupport::V2 => {
            emit_compact_metric(
                &sess.services.session_telemetry,
                "remote",
                /*manual*/ false,
            );
            run_inline_remote_auto_compact_task(
                Arc::clone(sess),
                step_context,
                fallback_step_context,
                client_session.turn_state(),
                initial_context_injection,
                reason,
                phase,
            )
            .await?;
        }
        RemoteCompactionSupport::Unsupported => {
            emit_compact_metric(
                &sess.services.session_telemetry,
                "local",
                /*manual*/ false,
            );
            run_inline_auto_compact_task(
                Arc::clone(sess),
                Arc::clone(turn_context),
                initial_context_injection,
                reason,
                phase,
            )
            .await?;
        }
    }
    Ok(())
}

#[instrument(level = "trace", skip_all)]
pub(crate) fn build_prompt(
    input: Vec<ConversationEntry>,
    step_context: &StepContext,
    base_instructions: BaseInstructions,
) -> Prompt {
    build_step_prompt(
        input,
        step_context,
        base_instructions,
        /*steps*/ None,
        /*tool_context*/ None,
    )
}

/// The steps slow thinking gives a background agent's task.
const SLOW_THINKING_WORKER_STEPS: u16 = 30;

/// The request for a step: in slow thinking it allows one call at most, offers only the tool
/// a correction step corrects, lets a report step call none, and carries the step's note and,
/// for a step offering a provider's tools, that provider's context.
fn build_step_prompt(
    mut input: Vec<ConversationEntry>,
    step_context: &StepContext,
    base_instructions: BaseInstructions,
    steps: Option<&ThinkingSteps>,
    tool_context: Option<&str>,
) -> Prompt {
    let turn_context = &step_context.turn;
    let step = steps.map(ThinkingSteps::kind);
    let tools = step_tools(step_context, step);
    // A background agent's step carries only its budget, its prompt being its instructions.
    if let Some(note) = steps.and_then(ThinkingSteps::budget_note) {
        input.push(
            ContextualUserFragment::into(crate::context::DeveloperInstructions::new(note))
                .recorded(crate::history_entries::step_origin(step_context)),
        );
    }
    // The prompt for the step, with guidance for the tools it offers.
    if let Some(steps) = steps.filter(|steps| steps.policy() == StepPolicy::Thinking) {
        let offered = if matches!(step, Some(StepKind::Report { .. })) {
            Vec::new()
        } else {
            offered_tool_names(&tools)
        };
        let mut prompt = codex_prompts::steps::step_prompt(
            codex_prompts::steps::Mode::Slow,
            steps.prompt_step(),
            &offered,
        );
        if let Some(context) = tool_context {
            prompt.push_str("\n\n");
            prompt.push_str(context);
        }
        input.push(
            ContextualUserFragment::into(crate::context::DeveloperInstructions::new(prompt))
                .recorded(crate::history_entries::step_origin(step_context)),
        );
    }
    let tool_choice = match step {
        Some(StepKind::Report { .. }) => crate::client_common::PromptToolChoice::None,
        _ => crate::client_common::PromptToolChoice::Auto,
    };
    Prompt {
        input,
        tools,
        parallel_tool_calls: step.is_none(),
        tool_choice,
        base_instructions,
        output_schema: turn_context.final_output_json_schema.clone(),
        output_schema_strict: true,
        max_output_tokens: None,
        required_stop_reason: None,
        executed_tool_calls: None,
        compact: false,
    }
}

/// The tools a step offers: a correction step offers only the tool it corrects, and a background
/// agent's last step only its result tool.
fn step_tools(
    step_context: &StepContext,
    step: Option<&StepKind>,
) -> std::sync::Arc<[codex_tools::ToolSpec]> {
    let mut tools = step_context.tool_router.model_visible_specs();
    if let Some(StepKind::Correct(tool) | StepKind::Finish(tool)) = step {
        tools = tools
            .iter()
            .filter_map(|spec| match spec {
                codex_tools::ToolSpec::Namespace(namespace)
                    if tool.namespace.as_deref() == Some(namespace.name.as_str()) =>
                {
                    let mut namespace = namespace.clone();
                    namespace.tools.retain(|member| match member {
                        codex_tools::NamespaceTool::Function(member) => member.name == tool.name,
                        codex_tools::NamespaceTool::Freeform(member) => member.name == tool.name,
                    });
                    (!namespace.tools.is_empty())
                        .then_some(codex_tools::ToolSpec::Namespace(namespace))
                }
                codex_tools::ToolSpec::Function(_) | codex_tools::ToolSpec::Freeform(_)
                    if tool.is_default_namespace() && spec.name() == tool.name =>
                {
                    Some(spec.clone())
                }
                _ => None,
            })
            .collect();
    }
    tools
}

/// The tools' names as the model sees them.
fn offered_tool_names(tools: &[codex_tools::ToolSpec]) -> Vec<&str> {
    tools
        .iter()
        .flat_map(|spec| match spec {
            codex_tools::ToolSpec::Namespace(namespace) => namespace
                .tools
                .iter()
                .map(|member| match member {
                    codex_tools::NamespaceTool::Function(member) => member.name.as_str(),
                    codex_tools::NamespaceTool::Freeform(member) => member.name.as_str(),
                })
                .collect::<Vec<_>>(),
            spec => vec![spec.name()],
        })
        .collect()
}

/// The context a provider gives a step of slow thinking that offers its tools.
async fn step_tool_context(
    sess: &Session,
    step_context: &StepContext,
    steps: Option<&ThinkingSteps>,
) -> Option<String> {
    let step = steps.map(ThinkingSteps::kind)?;
    if matches!(step, StepKind::Report { .. }) {
        return None;
    }
    let source = sess
        .services
        .thread_extension_data
        .get::<crate::tools::step_context::ToolStepContextSource>()?;
    let tools = step_tools(step_context, Some(step));
    // Screenshots reach only voice's replies, so slow thinking's context names none.
    source
        .for_step(
            &offered_tool_names(&tools),
            crate::tools::step_context::ScreenContext::Off,
        )
        .await
}

/// Waits while the user has paused the session's background agent task.
async fn wait_while_paused(sess: &Session) {
    loop {
        let resumed = {
            let state = sess.state.lock().await;
            if !state.worker_task.paused {
                return;
            }
            state.worker_task.resumed.clone()
        };
        let notified = resumed.notified();
        tokio::pin!(notified);
        // Registered before the check again, so a resume in between is not missed.
        notified.as_mut().enable();
        if !sess.state.lock().await.worker_task.paused {
            return;
        }
        notified.await;
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(deprecated)]
#[instrument(level = "trace",
    skip_all,
    fields(
        turn_id = %step_context.turn.sub_id,
        model = %step_context.settings.model_info.slug,
        cwd = %step_context.turn.cwd.display()
    )
)]
async fn run_sampling_request(
    sess: Arc<Session>,
    step_context: Arc<StepContext>,
    turn_store: Arc<codex_extension_api::ExtensionData>,
    turn_diff_tracker: SharedTurnDiffTracker,
    client_session: &mut ModelClientSession,
    responses_metadata: &CodexResponsesMetadata,
    input: Vec<ConversationEntry>,
    steps: Option<&ThinkingSteps>,
    cancellation_token: CancellationToken,
) -> CodexResult<(SamplingRequestResult, Vec<ConversationEntry>)> {
    let turn_context = Arc::clone(&step_context.turn);
    let base_instructions = sess.get_prompt_base_instructions().await;

    let tool_runtime = ToolCallRuntime::new(
        Arc::clone(&sess),
        Arc::clone(&step_context),
        Arc::clone(&turn_diff_tracker),
    );
    let _code_mode_worker = sess.services.code_mode_service.start_turn_worker(
        &sess,
        Arc::clone(&step_context),
        Arc::clone(&turn_diff_tracker),
    );
    let max_retries = turn_context.provider.info().stream_max_retries();
    let mut retry_state = ResponsesStreamRetryState::default();
    let mut initial_input = Some(input);
    let mut original_input = None;
    let running_work = (crate::tools::thinking_modes::ThinkingMode::of(&turn_context)
        == Some(crate::tools::thinking_modes::ThinkingMode::Slow))
    .then(|| crate::executor_notices::RunningWork {
        manager: crate::executors::manager(
            &turn_context.config.codex_home,
            turn_context.config.executor_adapters_dir.as_deref(),
        ),
        conversation: sess.thread_id.to_string(),
    });
    // Retries reuse the executed tool calls first attached to each output.
    let executed_tool_calls = sess.services.executed_tool_calls.as_ref().map(|recorder| {
        crate::client_common::PromptExecutedToolCalls {
            recorder: Arc::clone(recorder),
            retry_cache: Arc::default(),
        }
    });
    loop {
        // A retry must not attribute the next tool call to the previous response.
        turn_context
            .extension_data
            .remove::<codex_api::ResponseId>();
        let mut prompt_input = if let Some(input) = initial_input.take() {
            input
        } else {
            sess.clone_history().await.for_prompt(
                &step_context.settings.model_info.input_modalities,
                &crate::history_entries::step_origin(&step_context),
            )
        };
        // Each attempt sees the interrupted hand-overs and fresh work, including retries rebuilt
        // from history. These items belong only to the request, so settled hand-overs and
        // completed requests never linger in the conversation.
        let pending = sess
            .state
            .lock()
            .await
            .history
            .retained_context()
            .pending_reasoning_requests()
            .to_vec();
        // Slow thinking that took the user's turn over from voice sees the screens fast thinking
        // saw, before the user's words, in this turn's requests only.
        if crate::tools::thinking_modes::ThinkingMode::of(&turn_context)
            == Some(crate::tools::thinking_modes::ThinkingMode::Slow)
            && step_context
                .settings
                .model_info
                .input_modalities
                .contains(&codex_protocol::openai_models::InputModality::Image)
        {
            sess.conversation
                .add_turn_screens(&turn_context.sub_id, &mut prompt_input);
        }
        let pending = sess.reasoning_delegation.interrupted_requests(&pending);
        prompt_input.extend((!pending.is_empty()).then(|| {
            ContextualUserFragment::into(crate::context::PendingReasoning(pending))
                .recorded(crate::history_entries::step_origin(&step_context))
        }));
        prompt_input.extend(
            running_work
                .as_ref()
                .and_then(crate::executor_notices::RunningWork::blocks)
                .unwrap_or_default()
                .into_iter()
                .flat_map(|task| std::iter::once(task.block).chain(task.more))
                .map(|part| {
                    ContextualUserFragment::into(crate::context::RunningWorkTask(&part))
                        .recorded(crate::history_entries::step_origin(&step_context))
                }),
        );
        // Retries rebuild from history too: apply the same screenshot bound to every request.
        if matches!(
            crate::tools::thinking_modes::ThinkingMode::of(&turn_context),
            Some(crate::tools::thinking_modes::ThinkingMode::Worker(_))
        ) {
            crate::worker_screenshots::keep_latest(&mut prompt_input);
        }
        let tool_context = step_tool_context(&sess, step_context.as_ref(), steps).await;
        let prompt = crate::client_common::Prompt {
            executed_tool_calls: executed_tool_calls.clone(),
            ..build_step_prompt(
                prompt_input,
                step_context.as_ref(),
                base_instructions.clone(),
                steps,
                tool_context.as_deref(),
            )
        };
        let err = match try_run_sampling_request(
            tool_runtime.clone(),
            Arc::clone(&sess),
            Arc::clone(&step_context),
            Arc::clone(&turn_store),
            client_session,
            responses_metadata,
            Arc::clone(&turn_diff_tracker),
            &prompt,
            steps,
            cancellation_token.child_token(),
        )
        .await
        {
            Ok(output) => {
                client_session.credential_succeeded();
                return Ok((output, original_input.unwrap_or(prompt.input)));
            }
            Err(err) => match err.details() {
                CodexErrorDetails::ContextWindowExceeded => {
                    sess.set_total_tokens_full(&turn_context).await;
                    return Err(err);
                }
                CodexErrorDetails::UsageLimitReached(e) => {
                    let rate_limits = e.rate_limits.clone();
                    if let Some(rate_limits) = rate_limits {
                        sess.update_rate_limits(&turn_context, *rate_limits).await;
                    }
                    err
                }
                _ => err,
            },
        };

        if original_input.is_none() {
            original_input = Some(prompt.input);
        }

        handle_response_stream_error(
            &mut retry_state,
            max_retries,
            err,
            client_session,
            &sess,
            &step_context,
            ResponsesStreamRequest::Sampling,
        )
        .await?;
        turn_context.turn_timing_state.record_sampling_retry();
    }
}

#[allow(clippy::too_many_arguments)]
#[instrument(level = "trace",
    skip_all,
    fields(
        turn_id = %turn_context.sub_id,
        model = %model_info.slug,
    )
)]
pub(crate) async fn built_tools(
    sess: &Session,
    turn_context: &TurnContext,
    model_info: &codex_protocol::openai_models::ModelInfo,
    model_messages: Option<&ModelMessages>,
    environments: &TurnEnvironmentSnapshot,
    mcp: &Arc<codex_mcp::McpBinding>,
    step_store: &ExtensionData,
) -> CodexResult<Arc<ToolRouter>> {
    Ok(Arc::new(build_tool_router(
        sess,
        turn_context,
        model_info,
        model_messages,
        environments,
        mcp,
        step_store,
    )?))
}

/// What a step did, from the calls its reply made and the results of those that ran.
fn step_outcome(calls: &[StepCall], results: &[ToolResultEntry]) -> StepOutcome {
    let ran = calls.iter().find_map(|call| match call {
        StepCall::Ran { tool, call_id, .. } => Some((tool, call_id)),
        StepCall::Refused => None,
    });
    let Some((tool, call_id)) = ran else {
        return StepOutcome::NoToolRan {
            refused: !calls.is_empty(),
        };
    };
    let end = results
        .iter()
        .find(|result| result.call_id.as_deref() == Some(call_id.as_str()))
        .map_or(ToolEnd::Succeeded, crate::session::thinking_steps::tool_end);
    StepOutcome::Ran {
        tool: tool.clone(),
        end,
    }
}

#[derive(Debug)]
struct SamplingRequestResult {
    needs_follow_up: bool,
    last_agent_message: Option<String>,
    /// In a step of slow thinking: the calls the reply made, run or refused.
    step_calls: Vec<StepCall>,
    /// In a step of slow thinking: the reply's text to speak and its entry's id.
    answer: Option<(String, String)>,
    /// The results of the calls that ran.
    tool_results: Vec<ToolResultEntry>,
}

#[derive(Debug, Default)]
pub(super) struct AssistantMessageStreamParsers {
    parsers_by_item: HashMap<String, AssistantTextStreamParser>,
}

type ParsedAssistantTextDelta = AssistantTextChunk;

impl AssistantMessageStreamParsers {
    pub(super) fn new() -> Self {
        Self {
            parsers_by_item: HashMap::new(),
        }
    }

    fn parser_mut(&mut self, item_id: &str) -> &mut AssistantTextStreamParser {
        self.parsers_by_item.entry(item_id.to_string()).or_default()
    }

    pub(super) fn seed_item_text(&mut self, item_id: &str, text: &str) -> ParsedAssistantTextDelta {
        if text.is_empty() {
            return ParsedAssistantTextDelta::default();
        }
        self.parser_mut(item_id).push_str(text)
    }

    pub(super) fn parse_delta(&mut self, item_id: &str, delta: &str) -> ParsedAssistantTextDelta {
        self.parser_mut(item_id).push_str(delta)
    }

    pub(super) fn finish_item(&mut self, item_id: &str) -> ParsedAssistantTextDelta {
        let Some(mut parser) = self.parsers_by_item.remove(item_id) else {
            return ParsedAssistantTextDelta::default();
        };
        parser.finish()
    }

    fn drain_finished(&mut self) -> Vec<(String, ParsedAssistantTextDelta)> {
        let parsers_by_item = std::mem::take(&mut self.parsers_by_item);
        parsers_by_item
            .into_iter()
            .map(|(item_id, mut parser)| (item_id, parser.finish()))
            .collect()
    }
}

async fn emit_streamed_assistant_text_delta(
    sess: &Session,
    turn_context: &TurnContext,
    item_id: &str,
    parsed: ParsedAssistantTextDelta,
) {
    if parsed.is_empty() {
        return;
    }
    if !parsed.citations.is_empty() {
        // Citation extraction is intentionally local for now; we strip citations from display text
        // but do not yet surface them in protocol events.
        let _citations = parsed.citations;
    }
    if parsed.visible_text.is_empty() {
        return;
    }
    let event = AgentMessageContentDeltaEvent {
        thread_id: sess.thread_id.to_string(),
        turn_id: turn_context.sub_id.clone(),
        item_id: item_id.to_string(),
        delta: parsed.visible_text,
    };
    sess.send_event(turn_context, EventMsg::AgentMessageContentDelta(event))
        .await;
}

/// Flush buffered assistant text parser state when an assistant message item ends.
async fn flush_assistant_text_segments_for_item(
    sess: &Session,
    turn_context: &TurnContext,
    parsers: &mut AssistantMessageStreamParsers,
    item_id: &str,
) {
    let parsed = parsers.finish_item(item_id);
    emit_streamed_assistant_text_delta(sess, turn_context, item_id, parsed).await;
}

/// Flush any remaining buffered assistant text parser state at response completion.
async fn flush_assistant_text_segments_all(
    sess: &Session,
    turn_context: &TurnContext,
    parsers: &mut AssistantMessageStreamParsers,
) {
    for (item_id, parsed) in parsers.drain_finished() {
        emit_streamed_assistant_text_delta(sess, turn_context, &item_id, parsed).await;
    }
}

#[instrument(level = "trace", skip_all)]
async fn drain_in_flight(
    in_flight: &mut FuturesOrdered<InFlightFuture<'static>>,
    sess: Arc<Session>,
    step_context: &StepContext,
) -> CodexResult<Vec<ToolResultEntry>> {
    let turn_context = &step_context.turn;
    let mut results = Vec::new();
    while let Some(res) = in_flight.next().await {
        match res {
            Ok(entry) => {
                if let EntryBody::ToolResult(result) = &entry.body {
                    results.push(result.clone());
                }
                mark_thread_memory_mode_polluted_if_external_entry(
                    sess.as_ref(),
                    turn_context.as_ref(),
                    &entry.body,
                )
                .await;
                sess.record_conversation_items(
                    turn_context,
                    &step_context.settings.model_info,
                    vec![entry],
                )
                .await;
            }
            Err(err) => {
                error_or_panic(format!("in-flight tool future failed during drain: {err}"));
            }
        }
    }
    Ok(results)
}

fn assign_missing_streamed_entry_id(entry: &mut NewEntry, active_item: Option<&TurnItem>) {
    if entry.id.as_deref().is_some_and(|id| !id.is_empty()) {
        return;
    }
    entry.id = active_item
        .map(TurnItem::id)
        .filter(|item_id| !item_id.is_empty());
    entry.assign_missing_id();
}

#[allow(clippy::too_many_arguments)]
#[instrument(level = "trace",
    skip_all,
    fields(
        turn_id = %step_context.turn.sub_id,
        model = %step_context.settings.model_info.slug
    )
)]
async fn try_run_sampling_request(
    tool_runtime: ToolCallRuntime,
    sess: Arc<Session>,
    step_context: Arc<StepContext>,
    turn_store: Arc<codex_extension_api::ExtensionData>,
    client_session: &mut ModelClientSession,
    responses_metadata: &CodexResponsesMetadata,
    turn_diff_tracker: SharedTurnDiffTracker,
    prompt: &Prompt,
    step: Option<&ThinkingSteps>,
    cancellation_token: CancellationToken,
) -> CodexResult<SamplingRequestResult> {
    let turn_context = Arc::clone(&step_context.turn);
    let auth_mode = turn_context
        .provider
        .auth()
        .await
        .as_ref()
        .map(codex_login::CodexAuth::auth_mode);
    request_diagnostic_tags!(
        model = step_context.settings.model_info.slug.clone(),
        approval_policy = turn_context.approval_policy(),
        sandbox_policy = &turn_context.sandbox_policy(),
        effort = step_context.settings.reasoning_effort(),
        auth_mode = auth_mode,
        features = sess.features.enabled_features(),
    );
    let inference_trace = sess.services.rollout_thread_trace.inference_trace_context(
        turn_context.sub_id.as_str(),
        step_context.settings.model_info.slug.as_str(),
        turn_context.provider.info().name.as_str(),
    );
    let sampling_timing_guard = turn_context.turn_timing_state.begin_sampling();
    let uses_sequential_cutoff_reasoning_summaries = turn_context
        .config
        .features
        .enabled(Feature::ConcurrentReasoningSummaries)
        && turn_context.provider.info().is_openai();
    let mut stream = client_session
        .stream(
            prompt,
            &step_context.settings.model_info,
            &step_context.session_telemetry,
            step_context.settings.reasoning_effort().cloned(),
            step_context.settings.reasoning_summary,
            step_context.settings.service_tier.clone(),
            responses_metadata,
            &inference_trace,
        )
        .instrument(trace_span!("stream_request"))
        .or_cancel(&cancellation_token)
        .await??;
    let mut in_flight: FuturesOrdered<InFlightFuture<'static>> = FuturesOrdered::new();
    let mut needs_follow_up = false;
    let mut last_agent_message: Option<String> = None;
    let mut step_calls: Vec<StepCall> = Vec::new();
    let mut answer: Option<(String, String)> = None;
    let mut active_item: Option<TurnItem> = None;
    let mut active_tool_argument_diff_consumer: Option<(
        String,
        Box<dyn ToolArgumentDiffConsumer>,
    )> = None;
    let mut should_emit_turn_diff = false;
    let mut should_emit_token_count = false;
    const MAX_ANALYTICS_TOOL_CALL_IDS_PER_RESPONSE: usize = 256;
    let mut analytics_tool_call_ids = Vec::new();
    let reasoning_effort = step_context
        .settings
        .reasoning_effort()
        .or(step_context
            .settings
            .model_info
            .default_reasoning_level
            .as_ref())
        .map(std::string::ToString::to_string)
        .unwrap_or_else(|| "default".to_string());
    let mut assistant_message_stream_parsers = AssistantMessageStreamParsers::new();
    let defer_streamed_turn_items_for_contributors =
        !sess.services.extensions.turn_item_contributors().is_empty();
    let mut active_item_is_streaming_to_client = false;
    let receiving_span = trace_span!("receiving_stream");
    let outcome: CodexResult<SamplingRequestResult> = loop {
        let handle_responses = trace_span!(
            parent: &receiving_span,
            "handle_responses",
            otel.name = field::Empty,
            tool_name = field::Empty,
            from = field::Empty,
            codex.request.reasoning_effort = %reasoning_effort,
            gen_ai.usage.input_tokens = field::Empty,
            gen_ai.usage.cache_read.input_tokens = field::Empty,
            gen_ai.usage.cache_write.input_tokens = field::Empty,
            gen_ai.usage.output_tokens = field::Empty,
            codex.usage.reasoning_output_tokens = field::Empty,
            codex.usage.total_tokens = field::Empty,
        );

        let event = match stream
            .next()
            .instrument(trace_span!(parent: &handle_responses, "receiving"))
            .or_cancel(&cancellation_token)
            .await
        {
            Ok(event) => event,
            Err(codex_async_utils::CancelErr::Cancelled) => {
                break Err(CodexErr::TurnAborted);
            }
        };

        let event = match event {
            Some(Ok(event)) => event,
            Some(Err(err)) => break Err(err),
            None => {
                break Err(CodexErr::Stream(
                    "stream closed before response.completed".into(),
                ));
            }
        };

        sess.services
            .session_telemetry
            .record_responses(&handle_responses, &event);
        record_turn_ttft_metric(&turn_context, &event).await;

        match event {
            ResponseEvent::Created { response_id } => {
                if let Some(response_id) = response_id {
                    turn_context
                        .extension_data
                        .insert(codex_api::ResponseId(response_id));
                }
            }
            ResponseEvent::OutputItemDone(mut entry) => {
                assign_missing_streamed_entry_id(&mut entry, active_item.as_ref());
                if analytics_tool_call_ids.len() < MAX_ANALYTICS_TOOL_CALL_IDS_PER_RESPONSE {
                    let call_id = match &entry.body {
                        EntryBody::ToolCall(call) => call.call_id.as_deref(),
                        EntryBody::HostedTool(HostedToolEntry {
                            kind: HostedToolKind::WebSearch | HostedToolKind::ImageGeneration,
                            ..
                        }) => entry.id.as_deref(),
                        _ => None,
                    };
                    if let Some(call_id) = call_id {
                        analytics_tool_call_ids.push(call_id.to_string());
                    }
                }
                if let Some((_, mut consumer)) = active_tool_argument_diff_consumer.take()
                    && let Ok(Some(event)) = consumer.finish()
                {
                    sess.send_event(&turn_context, event).await;
                }
                let previously_active_item = active_item.take();
                let previously_streamed_item = if active_item_is_streaming_to_client {
                    previously_active_item
                } else {
                    None
                };
                active_item_is_streaming_to_client = false;
                if let Some(previous) = previously_streamed_item.as_ref()
                    && matches!(previous, TurnItem::AgentMessage(_))
                {
                    let item_id = previous.id();
                    flush_assistant_text_segments_for_item(
                        &sess,
                        &turn_context,
                        &mut assistant_message_stream_parsers,
                        &item_id,
                    )
                    .await;
                }

                let mut ctx = HandleOutputCtx {
                    sess: sess.clone(),
                    step_context: Arc::clone(&step_context),
                    turn_store: Arc::clone(&turn_store),
                    tool_runtime: tool_runtime.clone(),
                    cancellation_token: cancellation_token.child_token(),
                    step: step.map(|steps| StepAdmission {
                        kind: steps.kind().clone(),
                        earlier_calls: step_calls.len(),
                        max_batch_steps: match steps.policy() {
                            StepPolicy::Thinking => None,
                            StepPolicy::Worker { max_steps, .. } => {
                                Some(max_steps.saturating_sub(steps.taken()).saturating_sub(1))
                            }
                        },
                    }),
                };

                let output_result =
                    match handle_output_item_done(&mut ctx, entry, previously_streamed_item)
                        .instrument(handle_responses)
                        .await
                    {
                        Ok(output_result) => output_result,
                        Err(err) => break Err(err),
                    };
                if let Some(tool_future) = output_result.tool_future {
                    in_flight.push_back(tool_future);
                }
                if let Some(agent_message) = output_result.last_agent_message {
                    last_agent_message = Some(agent_message);
                }
                step_calls.extend(output_result.step_call);
                if output_result.answer.is_some() {
                    answer = output_result.answer;
                }
                needs_follow_up |= output_result.needs_follow_up;
            }
            ResponseEvent::OutputItemAdded(mut entry) => {
                assign_missing_streamed_entry_id(&mut entry, /*active_item*/ None);
                match &entry.body {
                    EntryBody::ToolCall(ToolCallEntry {
                        kind: ToolKind::Freeform,
                        call_id: Some(call_id),
                        name,
                        namespace,
                        ..
                    }) => {
                        let tool_name = ToolName::new(namespace.clone(), name.as_str());
                        active_tool_argument_diff_consumer = tool_runtime
                            .create_diff_consumer(&tool_name)
                            .map(|consumer| (call_id.clone(), consumer));
                    }
                    EntryBody::ToolCall(ToolCallEntry {
                        kind: ToolKind::Function,
                        ..
                    }) => {
                        active_tool_argument_diff_consumer = None;
                    }
                    _ => {}
                }
                if let Some(turn_item) = handle_non_tool_response_item(
                    sess.as_ref(),
                    TurnItemContributorPolicy::Skip,
                    &entry,
                )
                .await
                {
                    let mut turn_item = turn_item;
                    let stream_item_to_client = !defer_streamed_turn_items_for_contributors;
                    if stream_item_to_client
                        && matches!(turn_item, TurnItem::AgentMessage(_))
                        && let Some(raw_text) = raw_assistant_text(&entry.body)
                    {
                        let item_id = turn_item.id();
                        let mut seeded =
                            assistant_message_stream_parsers.seed_item_text(&item_id, &raw_text);
                        if let TurnItem::AgentMessage(agent_message) = &mut turn_item {
                            agent_message.content =
                                vec![codex_protocol::items::AgentMessageContent::Text {
                                    text: std::mem::take(&mut seeded.visible_text),
                                }];
                        }
                    }
                    if stream_item_to_client {
                        sess.emit_turn_item_started(&turn_context, &turn_item).await;
                    }
                    active_item = Some(turn_item);
                    active_item_is_streaming_to_client = stream_item_to_client;
                }
            }
            ResponseEvent::ServerModel(server_model) => {
                if !turn_context
                    .server_model_warning_emitted
                    .load(Ordering::Relaxed)
                    && sess
                        .maybe_warn_on_server_model_mismatch(&step_context, server_model)
                        .await
                {
                    turn_context
                        .server_model_warning_emitted
                        .store(true, Ordering::Relaxed);
                }
            }
            ResponseEvent::ServerReasoningIncluded(included) => {
                sess.set_server_reasoning_included(included).await;
            }
            ResponseEvent::RateLimits(snapshot) => {
                // Update internal state with latest rate limits, but defer sending until
                // token usage is available to avoid duplicate TokenCount events.
                sess.record_rate_limits_info(snapshot).await;
                should_emit_token_count = true;
            }
            ResponseEvent::ModelsEtag(etag) => {
                // Update internal state with latest models etag
                sess.services
                    .models_manager
                    .refresh_if_new_etag(etag, turn_context.config.http_client_factory())
                    .await;
            }
            ResponseEvent::Completed {
                response_id,
                token_usage,
                usage_metadata,
                end_turn,
            } => {
                flush_assistant_text_segments_all(
                    &sess,
                    &turn_context,
                    &mut assistant_message_stream_parsers,
                )
                .await;
                sess.record_observed_response_completed(
                    &turn_context,
                    &crate::history_entries::step_origin(&step_context),
                    &response_id,
                    token_usage.as_ref(),
                    usage_metadata.as_ref(),
                    client_session.usage_route(),
                    /*auxiliary_task*/ None,
                )
                .await;
                let budget_result = sess
                    .record_token_usage_info(&turn_context, token_usage.as_ref())
                    .await;
                should_emit_token_count = true;
                should_emit_turn_diff = true;
                if let Err(err) = budget_result {
                    break Err(err);
                }
                if let Some(false) = end_turn {
                    needs_follow_up = true;
                }
                break Ok(SamplingRequestResult {
                    needs_follow_up,
                    last_agent_message,
                    step_calls: std::mem::take(&mut step_calls),
                    answer: answer.take(),
                    tool_results: Vec::new(),
                });
            }
            ResponseEvent::OutputTextDelta(delta) => {
                // In review child threads, suppress assistant text deltas; the
                // UI will show a selection popup from the final ReviewOutput.
                if let Some(active) = active_item.as_ref() {
                    if !active_item_is_streaming_to_client {
                        continue;
                    }
                    let item_id = active.id();
                    if matches!(active, TurnItem::AgentMessage(_)) {
                        let parsed = assistant_message_stream_parsers.parse_delta(&item_id, &delta);
                        emit_streamed_assistant_text_delta(&sess, &turn_context, &item_id, parsed)
                            .await;
                    } else {
                        let event = AgentMessageContentDeltaEvent {
                            thread_id: sess.thread_id.to_string(),
                            turn_id: turn_context.sub_id.clone(),
                            item_id,
                            delta,
                        };
                        sess.send_event(&turn_context, EventMsg::AgentMessageContentDelta(event))
                            .await;
                    }
                } else {
                    error_or_panic("OutputTextDelta without active item".to_string());
                }
            }
            ResponseEvent::ToolCallInputDelta {
                item_id: _,
                call_id,
                delta,
            } => {
                let Some((active_call_id, consumer)) = active_tool_argument_diff_consumer.as_mut()
                else {
                    continue;
                };
                let call_id = match call_id {
                    Some(call_id) if call_id.as_str() != active_call_id.as_str() => continue,
                    Some(call_id) => call_id,
                    None => active_call_id.clone(),
                };
                if let Some(event) = consumer.consume_diff(turn_context.as_ref(), call_id, &delta) {
                    sess.send_event(&turn_context, event).await;
                }
            }
            ResponseEvent::ReasoningSummaryDelta {
                delta,
                summary_index,
            } => {
                if uses_sequential_cutoff_reasoning_summaries {
                    continue;
                }
                if let Some(active) = active_item.as_ref() {
                    if !active_item_is_streaming_to_client {
                        continue;
                    }
                    let event = ReasoningContentDeltaEvent {
                        thread_id: sess.thread_id.to_string(),
                        turn_id: turn_context.sub_id.clone(),
                        item_id: active.id(),
                        delta,
                        summary_index,
                    };
                    sess.send_event(&turn_context, EventMsg::ReasoningContentDelta(event))
                        .await;
                } else {
                    error_or_panic("ReasoningSummaryDelta without active item".to_string());
                }
            }
            ResponseEvent::ReasoningSummaryPartAdded { summary_index } => {
                if uses_sequential_cutoff_reasoning_summaries {
                    continue;
                }
                if let Some(active) = active_item.as_ref() {
                    if !active_item_is_streaming_to_client {
                        continue;
                    }
                    let event =
                        EventMsg::AgentReasoningSectionBreak(AgentReasoningSectionBreakEvent {
                            item_id: active.id(),
                            summary_index,
                        });
                    sess.send_event(&turn_context, event).await;
                } else {
                    error_or_panic("ReasoningSummaryPartAdded without active item".to_string());
                }
            }
            ResponseEvent::ReasoningSummaryDone {
                item_id,
                text,
                summary_index,
            } => {
                if !uses_sequential_cutoff_reasoning_summaries {
                    continue;
                }
                let Some(active) = active_item.as_ref() else {
                    continue;
                };
                if !active_item_is_streaming_to_client || active.id() != item_id {
                    continue;
                }
                if summary_index > 0 {
                    sess.send_event(
                        &turn_context,
                        EventMsg::AgentReasoningSectionBreak(AgentReasoningSectionBreakEvent {
                            item_id: item_id.clone(),
                            summary_index,
                        }),
                    )
                    .await;
                }
                let event = ReasoningContentDeltaEvent {
                    thread_id: sess.thread_id.to_string(),
                    turn_id: turn_context.sub_id.clone(),
                    item_id,
                    delta: text,
                    summary_index,
                };
                sess.send_event(&turn_context, EventMsg::ReasoningContentDelta(event))
                    .await;
            }
            ResponseEvent::ReasoningContentDelta {
                delta,
                content_index,
            } => {
                if let Some(active) = active_item.as_ref() {
                    if !active_item_is_streaming_to_client {
                        continue;
                    }
                    let event = ReasoningRawContentDeltaEvent {
                        thread_id: sess.thread_id.to_string(),
                        turn_id: turn_context.sub_id.clone(),
                        item_id: active.id(),
                        delta,
                        content_index,
                    };
                    sess.send_event(&turn_context, EventMsg::ReasoningRawContentDelta(event))
                        .await;
                } else {
                    error_or_panic("ReasoningRawContentDelta without active item".to_string());
                }
            }
        }
    };
    drop(sampling_timing_guard);

    flush_assistant_text_segments_all(&sess, &turn_context, &mut assistant_message_stream_parsers)
        .await;

    let tool_blocking_timing_guard = if in_flight.is_empty() {
        None
    } else {
        Some(turn_context.turn_timing_state.begin_tool_blocking())
    };
    let tool_results = drain_in_flight(&mut in_flight, sess.clone(), &step_context).await?;
    drop(tool_blocking_timing_guard);

    if should_emit_token_count {
        // A tool call such as request_user_input can intentionally pause the turn. Emit token
        // counts only after pending tools resolve so clients do not see progress events while the
        // turn is waiting on the user. This also needs to happen before returning cancellation so
        // token usage already recorded from the completed response is still persisted.
        sess.send_token_count_event(&turn_context).await;
    }

    if cancellation_token.is_cancelled() {
        return Err(CodexErr::TurnAborted);
    }

    if should_emit_turn_diff {
        let unified_diff = {
            let tracker = turn_diff_tracker.lock().await;
            tracker.get_unified_diff()
        };
        if let Some(unified_diff) = unified_diff {
            let msg = EventMsg::TurnDiff(TurnDiffEvent { unified_diff });
            sess.clone().send_event(&turn_context, msg).await;
        }
    }

    outcome.map(|result| SamplingRequestResult {
        tool_results,
        ..result
    })
}

pub(crate) fn get_last_assistant_message_from_turn<'a>(
    entries: impl DoubleEndedIterator<Item = &'a NewEntry>,
) -> Option<String> {
    for entry in entries.rev() {
        if let Some(message) = last_assistant_message_from_body(&entry.body) {
            return Some(message);
        }
    }
    None
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;
