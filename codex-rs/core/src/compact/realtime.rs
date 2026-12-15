//! Plaintext summaries of frozen prefixes; generation never edits the live history.
use super::SummaryDestination;
use super::drain_to_completed;
use crate::Prompt;
use crate::context::ContextualUserFragment;
use crate::context::RealtimeSummary;
use crate::context::RealtimeSummaryRequest;
use crate::context_manager::estimate_entry_token_count;
use crate::responses_metadata::CompactionTurnMetadata;
use crate::session::session::Session;
use crate::session::turn::get_last_assistant_message_from_turn;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolResultEntry;
use codex_model_provider::create_model_provider;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_turn_facts::CompactionImplementation;
use codex_turn_facts::CompactionPhase;
use codex_turn_facts::CompactionReason;
use codex_turn_facts::CompactionTrigger;
use codex_utils_output_truncation::approx_token_count;
use std::collections::HashSet;
use std::sync::Arc;

pub(crate) const SUMMARY_TOKENS: usize = 1_000;
pub(crate) const HISTORY_TOKENS: usize =
    crate::realtime_conversation::REALTIME_STARTUP_CONTEXT_TOKEN_BUDGET;
const INPUT_TOKENS: usize = 20_000;
/// A small model writes voice summaries, whatever the conversation's model is.
const SUMMARY_MODEL: &str = "gpt-6-luna";

/// Who writes voice's summaries.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SummaryWriter {
    /// The summary provider, with its small summary model.
    Provider(Box<crate::config::ServiceProvider>),
    /// The reasoning provider, with the conversation's own model.
    Reasoning,
}

/// Who writes voice's summaries: the provider named for them; when none is named, the default
/// one only if the user chose it for voice or reasoning, and otherwise the reasoning provider
/// with its own model. A conversation never goes to a provider the user did not choose: a Qwen
/// voice conversation is not summarized through OpenAI.
pub(crate) fn summary_writer(config: &crate::config::Config) -> SummaryWriter {
    let provider = config.voice_summary_provider();
    let chosen = config.service_providers.voice_summary.is_some()
        || provider.id == config.voice_provider().id
        || provider.id == config.model_provider_id;
    if chosen {
        SummaryWriter::Provider(Box::new(provider))
    } else {
        SummaryWriter::Reasoning
    }
}

/// Whether asking again cannot help: the provider refused the summary for its credential, or
/// its input does not fit the writer's context window.
pub(crate) fn summary_refused(err: &CodexErr) -> bool {
    matches!(err.http_status_code_value(), Some(401 | 403))
        || matches!(err.details(), CodexErrorDetails::ContextWindowExceeded)
}

/// Whether a writer with `context_window` can hold a summary's input.
pub(crate) fn writer_fits(context_window: Option<i64>) -> bool {
    context_window.is_none_or(|window| window > INPUT_TOKENS as i64)
}

/// Failures in a row, timeouts among them, after which a conversation's voice is no longer
/// summarized: each attempt is a whole request to the writer.
const MAX_SUMMARY_FAILURES: u32 = 3;

/// Voice's summaries that failed in a row.
#[derive(Debug, Default)]
pub(crate) struct SummaryFailures {
    in_a_row: u32,
}

impl SummaryFailures {
    pub(crate) fn stopped(&self) -> bool {
        self.in_a_row >= MAX_SUMMARY_FAILURES
    }

    /// A summary failed; true when no more are to be asked for.
    pub(crate) fn failed(&mut self, err: &CodexErr) -> bool {
        if summary_refused(err) {
            self.in_a_row = MAX_SUMMARY_FAILURES;
        } else {
            self.in_a_row += 1;
        }
        self.stopped()
    }

    pub(crate) fn succeeded(&mut self) {
        self.in_a_row = 0;
    }
}

pub(crate) enum SummaryRetry {
    SingleAttempt,
    ProviderRetries,
}

pub(crate) struct Summary {
    pub(crate) prefix: Vec<ConversationEntry>,
    /// Voice's summary, under the origin of the model that wrote it.
    pub(crate) entry: ConversationEntry,
    pub(crate) response_id: String,
}

/// Select a bounded, completed prefix, retaining the two newest dialogue messages when they fit.
/// A tool group cannot be cut between its call and output, even across interleaved messages.
pub(crate) fn prefix(entries: &[ConversationEntry], server_tokens: u64) -> Vec<ConversationEntry> {
    let cost = |entry: &ConversationEntry| estimate_entry_token_count(entry).max(0) as usize;
    let total = entries.iter().map(cost).sum::<usize>();
    if total <= HISTORY_TOKENS && server_tokens < 20_000 {
        return Vec::new();
    }
    let mut recent = entries
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| matches!(&entry.body, EntryBody::Message(_)))
        .nth(1)
        .map_or(entries.len(), |(index, _)| index);
    while recent < entries.len()
        && entries[recent..].iter().map(cost).sum::<usize>() > HISTORY_TOKENS - SUMMARY_TOKENS
    {
        recent += 1;
    }
    let mut open = HashSet::new();
    let mut used = 0;
    let mut end = 0;
    for (index, entry) in entries[..recent].iter().enumerate() {
        let entry_cost = cost(entry);
        if entry_cost > 10_000 || used + entry_cost > INPUT_TOKENS {
            break;
        }
        used += entry_cost;
        match &entry.body {
            EntryBody::ToolCall(ToolCallEntry {
                call_id: Some(call_id),
                ..
            }) => {
                open.insert(call_id.as_str());
            }
            EntryBody::ToolResult(ToolResultEntry {
                call_id: Some(call_id),
                ..
            }) => {
                open.remove(call_id.as_str());
            }
            _ => {}
        }
        if open.is_empty() {
            end = index + 1;
        }
        if end > 1 && total.saturating_sub(used) <= HISTORY_TOKENS - SUMMARY_TOKENS {
            break;
        }
    }
    // Replacing just an existing summary provides no reduction.
    if end == 0 || (end == 1 && matches!(&entries[0].body, EntryBody::Context(_))) {
        Vec::new()
    } else {
        entries[..end].to_vec()
    }
}

pub(crate) async fn summarize(
    session: &Arc<Session>,
    prefix: Vec<ConversationEntry>,
    retry: SummaryRetry,
) -> CodexResult<Summary> {
    // Voice summaries use their own provider, which need not be the reasoning one.
    let config = session.get_config().await;
    let writer = summary_writer(&config);
    let summary_provider = &match &writer {
        SummaryWriter::Provider(provider) => (**provider).clone(),
        SummaryWriter::Reasoning => crate::config::ServiceProvider {
            id: config.model_provider_id.clone(),
            info: config.model_provider.clone(),
        },
    };
    let own_provider = summary_provider.id != config.model_provider_id;
    let turn = if writer == SummaryWriter::Reasoning {
        // The reasoning provider writes it with the conversation's own model, which its
        // catalog has.
        let current = session.new_default_turn().await?;
        let model = current.model_info().slug.clone();
        current
            .with_model(model, &session.services.models_manager)
            .await?
    } else if own_provider {
        let auth_manager = Some(Arc::clone(&session.services.auth_manager));
        let provider = create_model_provider(summary_provider.info.clone(), auth_manager);
        let models_manager = provider.models_manager(
            codex_model_provider::models_cache_path(
                &config.codex_home,
                &summary_provider.id,
                &summary_provider.info,
            ),
            /*config_model_catalog*/ None,
        );
        let mut turn = session
            .new_default_turn()
            .await?
            .with_model(SUMMARY_MODEL.to_string(), &models_manager)
            .await?;
        let mut turn_config = (*turn.config).clone();
        turn_config.model_provider_id = summary_provider.id.clone();
        turn_config.model_provider = summary_provider.info.clone();
        turn.config = Arc::new(turn_config);
        turn.provider = provider;
        turn
    } else {
        session
            .new_default_turn()
            .await?
            .with_model(SUMMARY_MODEL.to_string(), &session.services.models_manager)
            .await?
    };
    let turn = Arc::new(turn);
    // A writer whose context window cannot hold the input is not asked.
    if !writer_fits(turn.model_context_window()) {
        return Err(CodexErr::from(CodexErrorDetails::ContextWindowExceeded));
    }
    let metadata = session
        .compaction_responses_metadata(
            &turn,
            CompactionTurnMetadata::new(
                CompactionTrigger::Auto,
                CompactionReason::ContextLimit,
                CompactionImplementation::Responses,
                CompactionPhase::MidTurn,
            ),
        )
        .await;
    let mut client = if own_provider {
        session
            .services
            .model_client
            .with_provider(
                summary_provider.info.clone(),
                summary_provider.id.clone(),
                Some(Arc::clone(&session.services.auth_manager)),
            )
            .new_session()
    } else {
        session.services.model_client.new_session()
    };
    let mut snapshot = crate::context_manager::ContextManager::new();
    snapshot.record_entries(
        &prefix,
        codex_utils_output_truncation::TruncationPolicy::Tokens(10_000),
    );
    let origin = crate::history_entries::turn_origin(&turn);
    let mut input = snapshot.for_voice_summary(&turn.model_info().input_modalities, &origin);
    input.push(ContextualUserFragment::into(RealtimeSummaryRequest).recorded(origin.clone()));
    let mut prompt = Prompt {
        input,
        base_instructions: session.get_prompt_base_instructions().await,
        ..Default::default()
    };
    let max_retries = match retry {
        SummaryRetry::SingleAttempt => 0,
        SummaryRetry::ProviderRetries => turn.provider.info().stream_max_retries(),
    };
    let mut retries = 0;
    let mut reductions = 0;
    loop {
        match drain_to_completed(
            session,
            &turn,
            &mut client,
            &metadata,
            &prompt,
            SummaryDestination::Isolated,
            "voice_summary",
        )
        .await
        {
            Ok((response_id, output)) => {
                let text = get_last_assistant_message_from_turn(output.iter()).unwrap_or_default();
                if text.trim().is_empty() {
                    return Err(CodexErr::Stream("voice summary was empty".into()));
                }
                if approx_token_count(&text) as usize <= SUMMARY_TOKENS {
                    let mut entry = ContextualUserFragment::into(RealtimeSummary(text));
                    entry.assign_missing_id();
                    let entry = entry.recorded(origin.clone());
                    return Ok(Summary {
                        prefix,
                        entry,
                        response_id,
                    });
                }
                if reductions > 0 || approx_token_count(&text) > 10_000 {
                    return Err(CodexErr::Stream(
                        "voice summary exceeded its context budget".into(),
                    ));
                }
                reductions += 1;
                prompt.input = vec![
                    ContextualUserFragment::into(RealtimeSummary(text)).recorded(origin.clone()),
                    ContextualUserFragment::into(RealtimeSummaryRequest).recorded(origin.clone()),
                ];
            }
            Err(err) => {
                if matches!(
                    err.details(),
                    CodexErrorDetails::Interrupted
                        | CodexErrorDetails::TurnAborted
                        | CodexErrorDetails::SessionBudgetExceeded
                        | CodexErrorDetails::ContextWindowExceeded
                ) || summary_refused(&err)
                    || retries >= max_retries
                {
                    return Err(err);
                }
                retries += 1;
                tracing::warn!(%err, retries, "voice summary retry");
                tokio::time::sleep(codex_async_utils::backoff(retries)).await;
            }
        }
    }
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;
