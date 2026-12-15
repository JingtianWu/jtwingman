//! The Apple Foundation Models adapter in the client: a prompt goes to the on-device model
//! through the helper the `codex-apple-fm` crate runs, and its reply comes back as JT's stream
//! events.

use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_apple_fm::APPLE_FM_API;
use codex_apple_fm::APPLE_FM_MAX_TOKENS;
use codex_apple_fm::native::AppleFm;
use codex_apple_fm::stream::build_request;
use codex_apple_fm::stream::empty_message;
use codex_apple_fm::stream::error_event;
use codex_apple_fm::stream::reply_events;
use codex_apple_fm::stream::validate_response;
use codex_model_provider::SharedModelProvider;
use codex_protocol::conversation::Context;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_transcript_policy::HistoryContext;
use codex_transcript_policy::PolicyModel;
use codex_transcript_policy::resolve_transcript_policy;
use codex_transcript_policy::sanitize_history;
use tokio::sync::mpsc;

use crate::client_common::Prompt;
use crate::client_common::ResponseStream;
use crate::contract_bridge::contract_messages;
use crate::contract_bridge::contract_tools;
use crate::contract_stream::response_stream;

/// Answers one prompt with the on-device model.
pub(crate) async fn stream_apple_fm(
    provider: &SharedModelProvider,
    provider_id: &str,
    prompt: &Prompt,
    model_info: &ModelInfo,
) -> Result<ResponseStream> {
    let data_dir = provider
        .auth_manager()
        .map(|auth_manager| auth_manager.codex_home().to_path_buf())
        .ok_or_else(|| {
            CodexErr::InvalidRequest(
                "Apple Foundation Models needs JT's data folder for its helper.".to_string(),
            )
        })?;
    let tools = contract_tools(&prompt.tools);
    let mut messages = contract_messages(&prompt.input);
    let policy = resolve_transcript_policy(&PolicyModel {
        provider: provider_id,
        api: APPLE_FM_API,
        model_id: &model_info.slug,
        reasoning: false,
        disables_reasoning_effort: false,
        claude: ClaudeModelRef::new(&model_info.slug),
    });
    let tool_names: Vec<String> = tools.tools.iter().map(|tool| tool.name.clone()).collect();
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: provider_id,
            api: APPLE_FM_API,
            tool_names: &tool_names,
        },
    );
    let context = Context {
        system_prompt: Some(prompt.base_instructions.text.clone()),
        messages,
        tools: Some(tools.tools),
    };
    let max_tokens = prompt
        .max_output_tokens
        .or_else(|| {
            model_info
                .max_output_tokens
                .and_then(|tokens| u64::try_from(tokens).ok())
        })
        .unwrap_or(APPLE_FM_MAX_TOKENS);
    let response_format = prompt.output_schema.clone();
    let request = build_request(&context, max_tokens, response_format.as_ref())
        .map_err(CodexErr::InvalidRequest)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default();
    let message = empty_message(provider_id, &model_info.slug, timestamp);
    let apple = AppleFm::new(data_dir);
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        // An interrupted turn drops the stream; the helper is then stopped with the run.
        let result = tokio::select! {
            _ = tx.closed() => return,
            result = apple.run(&request) => result,
        };
        let result = result.and_then(|result| {
            if let Some(schema) = &response_format {
                validate_response(&result, schema)?;
            }
            Ok(result)
        });
        let events = match result {
            Ok(result) => reply_events(message, result),
            Err(error) => vec![error_event(message, error)],
        };
        for event in events {
            if tx.send(event).await.is_err() {
                return;
            }
        }
    });
    Ok(response_stream(
        rx,
        tools.freeform,
        prompt.required_stop_reason,
    ))
}
