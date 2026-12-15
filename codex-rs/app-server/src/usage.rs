//! The usage report for clients: what JT's model calls and tool calls came to over the last
//! days, read from the usage store, with notable runs named from the thread store and the
//! delegations.

use std::collections::HashMap;

use chrono::Local;
use chrono::TimeZone;
use chrono::Utc;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::UsageActivity;
use codex_app_server_protocol::UsageCostStatus;
use codex_app_server_protocol::UsageModel;
use codex_app_server_protocol::UsageNotableKind;
use codex_app_server_protocol::UsageNotableRun;
use codex_app_server_protocol::UsageOverview;
use codex_app_server_protocol::UsageReportParams;
use codex_app_server_protocol::UsageReportResponse;
use codex_app_server_protocol::UsageRun;
use codex_app_server_protocol::UsageRunKind;
use codex_app_server_protocol::UsageSource;
use codex_app_server_protocol::UsageSourceSummary;
use codex_app_server_protocol::UsageTokens;
use codex_app_server_protocol::UsageTool;
use codex_app_server_protocol::UsageWeekday;
use codex_core::config::Config;
use codex_executor::ExecutorManager;
use codex_protocol::ThreadId;
use codex_rollout::StateDbHandle;
use codex_state::UsageCall;
use codex_state::UsageKind;
use codex_state::UsageToolCall;
use codex_usage::BillingMode;
use codex_usage::CostStatus;
use codex_usage::Credential;
use codex_usage::NotableKind;
use codex_usage::ReportQuery;
use codex_usage::RunId;
use codex_usage::RunKind;
use codex_usage::Tokens;

use crate::error_code::internal_error;
use crate::error_code::invalid_params;

/// The period when the client names none.
const DEFAULT_DAYS: u32 = 30;
const MAX_DAYS: u32 = 365;
const DAY_MS: i64 = 86_400_000;
const WEEKDAYS: [UsageWeekday; 7] = [
    UsageWeekday::Monday,
    UsageWeekday::Tuesday,
    UsageWeekday::Wednesday,
    UsageWeekday::Thursday,
    UsageWeekday::Friday,
    UsageWeekday::Saturday,
    UsageWeekday::Sunday,
];

pub(crate) struct Usage {
    /// The usage store and the conversations' names; `None` when JT could not open it.
    state_db: Option<StateDbHandle>,
    /// The tasks' instructions.
    delegations: ExecutorManager,
}

impl Usage {
    pub(crate) fn new(config: &Config, state_db: Option<StateDbHandle>) -> Self {
        Self {
            state_db,
            delegations: codex_core::executor_manager(
                config.codex_home.as_path(),
                config.executor_adapters_dir.as_deref(),
            ),
        }
    }

    pub(crate) async fn report(
        &self,
        params: UsageReportParams,
    ) -> Result<UsageReportResponse, JSONRPCErrorError> {
        let UsageReportParams { days, source } = params;
        let days = days.unwrap_or(DEFAULT_DAYS);
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(invalid_params(format!(
                "days must be from 1 to {MAX_DAYS}, not {days}"
            )));
        }
        let Some(state_db) = &self.state_db else {
            return Err(internal_error("JT's usage store is not available"));
        };
        let now = Utc::now();
        let since = now - chrono::Duration::milliseconds(i64::from(days) * DAY_MS);
        let store = state_db.usage();
        // Rows still queued would be missing; the report goes ahead with what is written.
        if !store.flush().await {
            tracing::warn!("usage writer did not flush before a report");
        }
        let calls = store
            .calls_since(since)
            .await
            .map_err(|error| internal_error(format!("could not read usage: {error}")))?;
        let tool_calls = store
            .tool_calls_since(since)
            .await
            .map_err(|error| internal_error(format!("could not read tool calls: {error}")))?;

        let calls: Vec<codex_usage::ModelCall> = calls.iter().map(model_call).collect();
        let tool_calls: Vec<codex_usage::ToolCall> = tool_calls.iter().map(tool_call).collect();
        let local_offset = |at_ms: i64| {
            Local
                .timestamp_millis_opt(at_ms)
                .single()
                .map_or(0, |time| i64::from(time.offset().local_minus_utc()))
        };
        let report = codex_usage::generate_report(
            &calls,
            &tool_calls,
            &ReportQuery {
                days,
                source: source.map(|source| match source {
                    UsageSource::Conversation => codex_usage::UsageSource::Conversation,
                    UsageSource::Voice => codex_usage::UsageSource::Voice,
                    UsageSource::Task => codex_usage::UsageSource::Task,
                    UsageSource::ScheduledRun => codex_usage::UsageSource::ScheduledRun,
                }),
                utc_offset_seconds: &local_offset,
            },
        );

        let mut names: HashMap<RunId, Option<String>> = HashMap::new();
        for notable in &report.notable {
            if !names.contains_key(&notable.run) {
                let name = self.run_name(state_db, &notable.run).await;
                names.insert(notable.run.clone(), name);
            }
        }

        Ok(UsageReportResponse {
            days: report.days,
            source,
            generated_at: now.timestamp(),
            overview: report.overview.map(|overview| UsageOverview {
                runs: count(overview.runs),
                api_calls: count(overview.api_calls),
                tool_calls: count(overview.tool_calls),
                tokens: usage_tokens(&overview.tokens),
                average_tokens_per_run: overview.average_tokens_per_run,
                estimated_cost_nanos: count(overview.estimated_cost_nanos),
                estimated_cost_label: overview.estimated_cost_label,
                included_cost_runs: count(overview.included_cost_runs),
                subscription_cost_runs: count(overview.subscription_cost_runs),
                unknown_cost_runs: count(overview.unknown_cost_runs),
                models_with_pricing: overview.models_with_pricing,
                models_without_pricing: overview.models_without_pricing,
                active_seconds: overview.active_seconds,
                active_time_label: overview.active_time_label,
                average_run_seconds: overview.average_run_seconds,
                average_run_label: overview.average_run_label,
                first_used_at: overview.first_used_at,
                last_used_at: overview.last_used_at,
            }),
            models: report
                .models
                .into_iter()
                .map(|model| UsageModel {
                    model: model.model,
                    runs: count(model.runs),
                    api_calls: count(model.api_calls),
                    tool_calls: count(model.tool_calls),
                    tokens: usage_tokens(&model.tokens),
                    cost_nanos: count(model.cost_nanos),
                    cost_label: model.cost_label,
                    cost_status: match model.cost_status {
                        CostStatus::Estimated => UsageCostStatus::Estimated,
                        CostStatus::Included => UsageCostStatus::Included,
                        CostStatus::Subscription => UsageCostStatus::Subscription,
                        CostStatus::Unknown => UsageCostStatus::Unknown,
                    },
                    has_pricing: model.has_pricing,
                })
                .collect(),
            sources: report
                .sources
                .into_iter()
                .map(|entry| UsageSourceSummary {
                    source: match entry.source {
                        codex_usage::UsageSource::Conversation => UsageSource::Conversation,
                        codex_usage::UsageSource::Voice => UsageSource::Voice,
                        codex_usage::UsageSource::Task => UsageSource::Task,
                        codex_usage::UsageSource::ScheduledRun => UsageSource::ScheduledRun,
                    },
                    runs: count(entry.runs),
                    api_calls: count(entry.api_calls),
                    tool_calls: count(entry.tool_calls),
                    tokens: usage_tokens(&entry.tokens),
                })
                .collect(),
            tools: report
                .tools
                .into_iter()
                .map(|tool| UsageTool {
                    name: tool.name,
                    count: count(tool.count),
                    percentage: tool.percentage,
                })
                .collect(),
            activity: report.activity.map(|activity| UsageActivity {
                by_weekday: activity.by_weekday.into_iter().map(count).collect(),
                by_hour: activity.by_hour.into_iter().map(count).collect(),
                busiest_weekday: WEEKDAYS[activity.busiest_weekday],
                busiest_hour: u8::try_from(activity.busiest_hour).unwrap_or_default(),
                active_days: count(activity.active_days),
                best_streak: count(activity.best_streak),
            }),
            notable: report
                .notable
                .into_iter()
                .map(|notable| UsageNotableRun {
                    kind: match notable.kind {
                        NotableKind::LongestRun => UsageNotableKind::LongestRun,
                        NotableKind::MostTokens => UsageNotableKind::MostTokens,
                        NotableKind::MostToolCalls => UsageNotableKind::MostToolCalls,
                    },
                    run: UsageRun {
                        kind: match notable.run.kind {
                            RunKind::Conversation => UsageRunKind::Conversation,
                            RunKind::Task => UsageRunKind::Task,
                        },
                        name: names.get(&notable.run).cloned().flatten(),
                        id: notable.run.id,
                    },
                    value: count(notable.value),
                    value_label: notable.value_label,
                    started_at: notable.started_at,
                })
                .collect(),
        })
    }

    /// A conversation by its name, else its title; a task by its instruction.
    async fn run_name(&self, state_db: &StateDbHandle, run: &RunId) -> Option<String> {
        match run.kind {
            RunKind::Conversation => {
                let thread_id = ThreadId::from_string(&run.id).ok()?;
                let thread = state_db.get_thread(thread_id).await.ok()??;
                [thread.name, Some(thread.title)]
                    .into_iter()
                    .flatten()
                    .find(|name| !name.trim().is_empty())
            }
            RunKind::Task => self
                .delegations
                .get(&run.id)
                .ok()
                .map(|record| record.instruction),
        }
    }
}

/// A stored model call as the report reads it: its source from its kind and schedule, and its
/// billing provider from its provider and which subscription, if any, covers it.
fn model_call(call: &UsageCall) -> codex_usage::ModelCall {
    let billing_mode = call.billing_mode.as_deref();
    let credential = if billing_mode == Some(BillingMode::SubscriptionIncluded.as_str()) {
        Credential::ChatGptSignIn
    } else if billing_mode == Some(BillingMode::SubscriptionSignIn.as_str()) {
        Credential::SignIn
    } else {
        Credential::Other
    };
    let tokens = |value: i64| u64::try_from(value).unwrap_or_default();
    codex_usage::ModelCall {
        occurred_at_ms: call.occurred_at.timestamp_millis(),
        thread_id: call.thread_id.to_string(),
        source: stored_source(call.kind, call.schedule_id.as_deref()),
        delegation_id: call.delegation_id.clone(),
        model: call.model.clone(),
        billing_provider: codex_usage::billing_provider(&call.provider, credential).to_string(),
        billing_base_url: call.billing_base_url.clone().unwrap_or_default(),
        tokens: Tokens {
            input: tokens(call.input_tokens),
            cache_read: tokens(call.cache_read_tokens),
            cache_write: tokens(call.cache_write_tokens),
            output: tokens(call.output_tokens),
            reasoning: tokens(call.reasoning_tokens),
        },
        estimated_cost_nanos: call
            .estimated_cost_nanos
            .and_then(|nanos| u64::try_from(nanos).ok()),
        cost_status: match call.cost_status.as_str() {
            "estimated" => CostStatus::Estimated,
            "included" => CostStatus::Included,
            "subscription" => CostStatus::Subscription,
            _ => CostStatus::Unknown,
        },
    }
}

fn tool_call(call: &UsageToolCall) -> codex_usage::ToolCall {
    codex_usage::ToolCall {
        occurred_at_ms: call.occurred_at.timestamp_millis(),
        thread_id: call.thread_id.to_string(),
        source: stored_source(call.kind, call.schedule_id.as_deref()),
        name: call.name.clone(),
    }
}

/// A task a schedule started is a scheduled run.
fn stored_source(kind: UsageKind, schedule_id: Option<&str>) -> codex_usage::UsageSource {
    match (kind, schedule_id) {
        (UsageKind::Conversation, _) => codex_usage::UsageSource::Conversation,
        (UsageKind::Voice, _) => codex_usage::UsageSource::Voice,
        (UsageKind::Task, Some(_)) => codex_usage::UsageSource::ScheduledRun,
        (UsageKind::Task, None) => codex_usage::UsageSource::Task,
    }
}

fn usage_tokens(tokens: &Tokens) -> UsageTokens {
    UsageTokens {
        input: count(tokens.input),
        cache_read: count(tokens.cache_read),
        cache_write: count(tokens.cache_write),
        output: count(tokens.output),
        reasoning: count(tokens.reasoning),
        total: count(tokens.total()),
    }
}

fn count(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}
