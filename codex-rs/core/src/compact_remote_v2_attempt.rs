use std::sync::Arc;

use super::RemoteCompactionV2Output;
use super::run_remote_compaction_request_v2;
use crate::Prompt;
use crate::client::ModelClientSession;
use crate::compact_remote::trim_function_call_history_to_fit_context_window;
use crate::responses_metadata::CompactionTurnMetadata;
use crate::session::session::Session;
use crate::session::step_context::StepContext;
use codex_history::CodexHarnessMetadata;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::TokenUsage;
use codex_rollout_trace::CompactionTraceContext;
use tracing::info;

pub(super) struct RemoteCompactV2Attempt {
    pub(super) trace_input_history: Option<Vec<ResponseItem>>,
    pub(super) prompt_input: Vec<ResponseItem>,
    pub(super) prompt_input_metadata: Vec<Option<CodexHarnessMetadata>>,
    pub(super) compaction_output: ResponseItem,
    pub(super) token_usage: Option<TokenUsage>,
    /// Keeps a session created for standalone compaction alive through lifecycle completion.
    pub(super) owned_client_session: Option<ModelClientSession>,
}

pub(super) async fn run_remote_compact_v2_attempt(
    sess: &Arc<Session>,
    step_context: &Arc<StepContext>,
    client_session: Option<&mut ModelClientSession>,
    compaction_trace: &CompactionTraceContext,
    compaction_metadata: CompactionTurnMetadata,
) -> CodexResult<RemoteCompactV2Attempt> {
    let turn_context = &step_context.turn;
    let mut history = sess.clone_history().await;
    let base_instructions = sess.get_prompt_base_instructions().await;
    let (rewritten_outputs, _) = trim_function_call_history_to_fit_context_window(
        &mut history,
        turn_context.as_ref(),
        &base_instructions,
    );
    if rewritten_outputs > 0 {
        info!(
            turn_id = %turn_context.sub_id,
            rewritten_outputs,
            "rewrote history outputs before remote compaction v2"
        );
    }

    let trace_input_history = compaction_trace.is_enabled().then(|| {
        crate::history_entries::to_envelopes(history.entries())
            .into_iter()
            .map(|envelope| envelope.item)
            .collect()
    });
    let origin = crate::history_entries::turn_origin(turn_context);
    let input = history.for_prompt(&turn_context.model_info().input_modalities, &origin);
    // The compacted history is rebuilt from the Responses items the endpoint read.
    let (prompt_input, prompt_input_metadata): (Vec<_>, Vec<_>) =
        crate::history_entries::to_envelopes(&input)
            .into_iter()
            .map(|envelope| (envelope.item, envelope.metadata))
            .unzip();
    let tool_router = &step_context.tool_router;
    let prompt = Prompt {
        input,
        tools: tool_router.model_visible_specs(),
        parallel_tool_calls: true,
        tool_choice: crate::client_common::PromptToolChoice::Auto,
        base_instructions,
        output_schema: None,
        output_schema_strict: true,
        max_output_tokens: None,
        required_stop_reason: None,
        executed_tool_calls: None,
        compact: true,
    };

    let mut responses_metadata = sess
        .compaction_responses_metadata(turn_context.as_ref(), compaction_metadata)
        .await;
    responses_metadata.tool_namespaces_info = tool_router.tool_namespaces_info().cloned();
    let trace_attempt = compaction_trace.start_attempt(&serde_json::json!({
        "model": turn_context.model_info().slug.as_str(),
        "instructions": prompt.base_instructions.text.as_str(),
        "input": prompt.get_formatted_input_for_request(/*use_responses_lite*/ false),
        "parallel_tool_calls": prompt.parallel_tool_calls,
    }));
    let mut owned_client_session = None;
    let client_session = match client_session {
        Some(client_session) => client_session,
        None => owned_client_session.insert(sess.services.model_client.new_session()),
    };
    let compaction_output_result = run_remote_compaction_request_v2(
        sess,
        step_context,
        client_session,
        &prompt,
        &responses_metadata,
    )
    .await;
    trace_attempt.record_result(
        compaction_output_result
            .as_ref()
            .map(|output| std::slice::from_ref(&output.compaction_output)),
    );
    let RemoteCompactionV2Output {
        compaction_output,
        token_usage,
    } = compaction_output_result?;
    Ok(RemoteCompactV2Attempt {
        trace_input_history,
        prompt_input,
        prompt_input_metadata,
        compaction_output,
        token_usage,
        owned_client_session,
    })
}
