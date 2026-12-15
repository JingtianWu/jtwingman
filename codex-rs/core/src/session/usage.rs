//! Per-call usage accounting for replies, auxiliary jobs and voice.

use chrono::Utc;
use codex_history::entry::EntryOrigin;
use codex_protocol::ThreadId;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::TokenUsage;
use codex_state::UsageCall;
use codex_state::UsageKind;
use codex_state::UsageStore;
use codex_state::UsageToolCall;
use codex_tools::ToolName;
use codex_voice::VoiceEvent;
use codex_voice::VoiceUsage;

use super::Session;
use super::TurnContext;

impl Session {
    /// Counts one completed model call's `usage` in the usage store, with the work it served
    /// and its estimated cost, without waiting for the write. `origin` names the provider and
    /// model that answered; `route` the endpoint and billing mode it went by. An auxiliary
    /// job's call that used nothing is not counted.
    pub(crate) fn record_model_usage(
        &self,
        turn_context: &TurnContext,
        origin: &EntryOrigin,
        usage: &TokenUsage,
        route: Option<&codex_usage::BillingRoute>,
        auxiliary_task: Option<&str>,
    ) {
        let Some(store) = &self.services.usage else {
            return;
        };
        let canonical = codex_usage::CanonicalUsage::from(usage);
        if auxiliary_task.is_some() && canonical == codex_usage::CanonicalUsage::default() {
            return;
        }
        // Local models have no network route. Every remote request supplies the endpoint
        // and credential classification its client actually used.
        let local_route;
        let route = match route {
            Some(route) => route,
            None => {
                local_route =
                    codex_usage::resolve_billing_route(&origin.model, &origin.provider, "");
                &local_route
            }
        };
        let agent = task_agent(turn_context);
        store.record_call(UsageCall {
            kind: work_kind(turn_context, agent),
            conversation_id: task_conversation(turn_context, agent),
            agent: agent.map(str::to_string),
            delegation_id: turn_context.config.worker_delegation_id.clone(),
            schedule_id: turn_context.config.worker_schedule_id.clone(),
            auxiliary_task: auxiliary_task.map(str::to_string),
            ..priced_call(self.thread_id, origin, &origin.model, &canonical, route)
        });
    }

    /// Counts one tool call in the thinking model's output, by `name`, without waiting for the
    /// write. Voice's calls are counted separately by [`VoiceUsageCounter`].
    pub(crate) fn record_tool_call(&self, turn_context: &TurnContext, name: &ToolName) {
        let Some(store) = &self.services.usage else {
            return;
        };
        let agent = task_agent(turn_context);
        store.record_tool_call(UsageToolCall {
            occurred_at: Utc::now(),
            thread_id: self.thread_id,
            kind: work_kind(turn_context, agent),
            conversation_id: task_conversation(turn_context, agent),
            agent: agent.map(str::to_string),
            schedule_id: turn_context.config.worker_schedule_id.clone(),
            // The flat name voice's model calls the same tool by.
            name: codex_tools::code_mode_name_for_tool_name(name),
        });
    }

    /// What counts voice's replies, transcriptions and tool calls on this conversation: `origin`
    /// names the voice provider, adapter and model, `base_url` the endpoint the session connects
    /// to, and `transcription_model` the model that transcribes the user's speech.
    pub(crate) fn voice_usage_counter(
        &self,
        origin: &EntryOrigin,
        base_url: &str,
        transcription_model: &str,
    ) -> Option<VoiceUsageCounter> {
        let store = self.services.usage.clone()?;
        Some(VoiceUsageCounter {
            store,
            thread_id: self.thread_id,
            origin: origin.clone(),
            base_url: base_url.to_string(),
            transcription_model: transcription_model.to_string(),
        })
    }
}

/// The background agent whose task `turn_context` runs; `None` in a conversation.
fn task_agent(turn_context: &TurnContext) -> Option<&'static str> {
    match &turn_context.session_source {
        SessionSource::Internal(InternalSessionSource::ComputerUse) => {
            Some(codex_executor::COMPUTER_USE_EXECUTOR_ID)
        }
        SessionSource::Internal(InternalSessionSource::BrowserUse) => {
            Some(codex_executor::BROWSER_USE_EXECUTOR_ID)
        }
        SessionSource::Internal(InternalSessionSource::Briefing) => {
            Some(codex_executor::BRIEFING_EXECUTOR_ID)
        }
        SessionSource::Internal(InternalSessionSource::PdfForm) => {
            Some(codex_executor::PDF_FORM_EXECUTOR_ID)
        }
        _ => None,
    }
}

/// The conversation whose task this work is, a background agent's or a goal's judgement: the
/// conversation that started the work's thread. `None` in a conversation, whose own thread is
/// the conversation.
fn task_conversation(turn_context: &TurnContext, agent: Option<&str>) -> Option<ThreadId> {
    match work_kind(turn_context, agent) {
        UsageKind::Task => turn_context.parent_thread_id,
        _ => None,
    }
}

/// A background agent's work is a task, and so is a goal's judgement, counted under the goal's
/// delegation; anything else is the conversation's.
fn work_kind(turn_context: &TurnContext, agent: Option<&str>) -> UsageKind {
    if agent.is_some()
        || matches!(
            turn_context.session_source,
            SessionSource::Internal(InternalSessionSource::GoalJudge)
        )
    {
        UsageKind::Task
    } else {
        UsageKind::Conversation
    }
}

/// The auxiliary job a transcription of the user's speech is counted under.
const TRANSCRIPTION_TASK: &str = "transcription";

/// Counts each voice reply's and each transcription's usage as its adapter reports it, and
/// each tool call the voice model makes.
#[derive(Clone)]
pub(crate) struct VoiceUsageCounter {
    store: UsageStore,
    thread_id: ThreadId,
    origin: EntryOrigin,
    base_url: String,
    transcription_model: String,
}

impl VoiceUsageCounter {
    /// Counts what `event` used, when it is a reply's end or a transcript that reports usage;
    /// a reply counts whatever its status, as the provider bills it either way. A tool call,
    /// silence included, counts once by name as the model made it, whether or not it runs.
    pub(crate) fn count(&self, event: &VoiceEvent) {
        let (model, auxiliary_task, usage) = match event {
            VoiceEvent::ToolCall { name, .. } => {
                self.count_tool_call(name);
                return;
            }
            VoiceEvent::Silence { .. } => {
                self.count_tool_call(codex_voice::REMAIN_SILENT_TOOL_NAME);
                return;
            }
            VoiceEvent::ReplyDone {
                usage: Some(usage), ..
            }
            | VoiceEvent::ReadoutUsage(usage) => (self.origin.model.as_str(), None, usage),
            VoiceEvent::InputTranscriptDone {
                usage: Some(usage), ..
            } => (
                self.transcription_model.as_str(),
                Some(TRANSCRIPTION_TASK),
                usage,
            ),
            _ => return,
        };
        let VoiceUsage {
            input_tokens,
            cached_tokens,
            output_tokens,
            reasoning_tokens,
            input_audio_tokens,
            output_audio_tokens,
            total_tokens: _,
        } = *usage;
        let canonical = codex_usage::CanonicalUsage {
            input_tokens: input_tokens.saturating_sub(cached_tokens),
            output_tokens,
            cache_read_tokens: cached_tokens,
            reasoning_tokens,
            ..codex_usage::CanonicalUsage::default()
        };
        // As for thinking's auxiliary jobs, a transcription that used nothing is not counted.
        if auxiliary_task.is_some() && canonical == codex_usage::CanonicalUsage::default() {
            return;
        }
        let route =
            codex_usage::resolve_billing_route(model, &self.origin.provider, &self.base_url);
        self.store.record_call(UsageCall {
            kind: UsageKind::Voice,
            auxiliary_task: auxiliary_task.map(str::to_string),
            input_audio_tokens: count(input_audio_tokens),
            output_audio_tokens: count(output_audio_tokens),
            ..priced_call(self.thread_id, &self.origin, model, &canonical, &route)
        });
    }

    fn count_tool_call(&self, name: &str) {
        self.store.record_tool_call(UsageToolCall {
            occurred_at: Utc::now(),
            thread_id: self.thread_id,
            kind: UsageKind::Voice,
            conversation_id: None,
            agent: None,
            schedule_id: None,
            name: name.to_string(),
        });
    }
}

fn count(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

/// One call of `model` on `thread_id`, with its tokens and its estimated cost by `route`; the
/// work it served is left for the caller to name.
fn priced_call(
    thread_id: ThreadId,
    origin: &EntryOrigin,
    model: &str,
    usage: &codex_usage::CanonicalUsage,
    route: &codex_usage::BillingRoute,
) -> UsageCall {
    let cost = codex_usage::estimate_usage_cost(model, usage, &route.provider, &route.base_url);
    UsageCall {
        occurred_at: Utc::now(),
        thread_id,
        kind: UsageKind::Conversation,
        conversation_id: None,
        agent: None,
        delegation_id: None,
        schedule_id: None,
        auxiliary_task: None,
        provider: origin.provider.clone(),
        api: origin.api.clone(),
        model: model.to_string(),
        billing_base_url: (!route.base_url.is_empty()).then(|| route.base_url.clone()),
        billing_mode: Some(route.billing_mode.as_str().to_string()),
        input_tokens: count(usage.input_tokens),
        cache_read_tokens: count(usage.cache_read_tokens),
        cache_write_tokens: count(usage.cache_write_tokens),
        output_tokens: count(usage.output_tokens),
        reasoning_tokens: count(usage.reasoning_tokens),
        input_audio_tokens: 0,
        output_audio_tokens: 0,
        estimated_cost_nanos: cost.amount_nanos.map(count),
        cost_status: cost.status.as_str().to_string(),
        cost_source: cost.source.as_str().to_string(),
        pricing_version: cost.pricing_version.map(str::to_string),
    }
}
