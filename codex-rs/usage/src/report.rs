//! The usage report: what JT's model calls and tool calls came to over a period, in the
//! sections of an insights report (overview, cost, models, sources, tools, activity and
//! notable runs).
//!
//! A run is a conversation (its thread, typed or spoken) or a task (its delegation, retries
//! included). A run's span in the period is from its first to its last model call there, so a
//! conversation that lasts weeks counts only for the part of it the period holds.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::collections::HashSet;

use crate::CostStatus;
use crate::format_cost_label;
use crate::has_known_pricing;
use crate::pricing::SUBSCRIPTION_LABEL;

const MILLIS_PER_SECOND: i64 = 1_000;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_DAY: i64 = 86_400;
/// Day 0 of the Unix epoch was a Thursday; weekdays count from Monday.
const EPOCH_WEEKDAY: i64 = 3;

/// The kind of work usage came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsageSource {
    /// Slow thinking in a conversation, with its compaction and summaries.
    Conversation,
    /// Voice replies and transcription.
    Voice,
    /// A background task the user or JT started.
    Task,
    /// A background task a schedule started.
    ScheduledRun,
}

/// What a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunKind {
    /// A conversation, by its thread id.
    Conversation,
    /// A background task, by its delegation id (its thread id when it has none).
    Task,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RunId {
    pub kind: RunKind,
    pub id: String,
}

/// One completed model call, as the usage store keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCall {
    pub occurred_at_ms: i64,
    pub thread_id: String,
    pub source: UsageSource,
    pub delegation_id: Option<String>,
    pub model: String,
    /// The provider the call is billed by, as pricing names it.
    pub billing_provider: String,
    pub billing_base_url: String,
    pub tokens: Tokens,
    /// `None` when the cost is unknown.
    pub estimated_cost_nanos: Option<u64>,
    pub cost_status: CostStatus,
}

/// One tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub occurred_at_ms: i64,
    pub thread_id: String,
    pub source: UsageSource,
    pub name: String,
}

/// Token counts in the buckets prices are quoted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Input read neither from nor into the prompt cache.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// The reasoning part of the output.
    pub reasoning: u64,
}

impl Tokens {
    /// Input, cache reads, cache writes and output; reasoning is part of the output.
    pub fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output
    }

    fn add(&mut self, other: &Tokens) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
        self.reasoning += other.reasoning;
    }
}

/// What a report covers.
pub struct ReportQuery<'a> {
    pub days: u32,
    /// Only this source's usage, when given.
    pub source: Option<UsageSource>,
    /// The user's offset from UTC in seconds at a moment given in Unix milliseconds.
    pub utc_offset_seconds: &'a dyn Fn(i64) -> i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageReport {
    pub days: u32,
    pub source: Option<UsageSource>,
    /// `None` when the period has no model calls; every list is then empty too.
    pub overview: Option<Overview>,
    /// Most tokens first, then most runs.
    pub models: Vec<ModelUsage>,
    /// Most runs first.
    pub sources: Vec<SourceUsage>,
    /// Most calls first.
    pub tools: Vec<ToolUsage>,
    pub activity: Option<Activity>,
    pub notable: Vec<NotableRun>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overview {
    pub runs: u64,
    pub api_calls: u64,
    pub tool_calls: u64,
    /// The sum of the model table, auxiliary calls included.
    pub tokens: Tokens,
    pub average_tokens_per_run: f64,
    /// The sum of the model table's estimated costs.
    pub estimated_cost_nanos: u64,
    pub estimated_cost_label: String,
    /// Runs whose main model a ChatGPT sign-in covers.
    pub included_cost_runs: u64,
    /// Runs whose main model another provider's subscription sign-in covers, not billed per
    /// token.
    pub subscription_cost_runs: u64,
    /// Runs whose main model has no price.
    pub unknown_cost_runs: u64,
    pub models_with_pricing: Vec<String>,
    pub models_without_pricing: Vec<String>,
    /// The runs' spans added up; a run with one call has none.
    pub active_seconds: i64,
    pub active_time_label: String,
    pub average_run_seconds: i64,
    pub average_run_label: String,
    /// Unix seconds of the first and the last model call in the period.
    pub first_used_at: i64,
    pub last_used_at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelUsage {
    /// The model's name without its provider prefix; "unknown" when it had none.
    pub model: String,
    pub runs: u64,
    pub api_calls: u64,
    /// The tool calls of the runs this model was the main model of.
    pub tool_calls: u64,
    pub tokens: Tokens,
    pub cost_nanos: u64,
    /// The known cost; "subscription, not billed per token" when there is none and the latest
    /// call was on a subscription sign-in.
    pub cost_label: String,
    /// The status of the model's latest call.
    pub cost_status: CostStatus,
    pub has_pricing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceUsage {
    pub source: UsageSource,
    /// Runs with usage from this source.
    pub runs: u64,
    pub api_calls: u64,
    pub tool_calls: u64,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUsage {
    pub name: String,
    pub count: u64,
    pub percentage: f64,
}

/// When runs started, in the user's local time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    /// Runs started on each weekday, Monday first.
    pub by_weekday: Vec<u64>,
    /// Runs started in each hour of the day, midnight first.
    pub by_hour: Vec<u64>,
    /// The first weekday with the most runs, Monday = 0.
    pub busiest_weekday: usize,
    /// The first hour with the most runs.
    pub busiest_hour: usize,
    pub active_days: u64,
    /// The most consecutive days with a run started.
    pub best_streak: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotableKind {
    LongestRun,
    MostTokens,
    MostToolCalls,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotableRun {
    pub kind: NotableKind,
    pub run: RunId,
    /// Seconds for the longest run; input and output tokens; tool calls.
    pub value: u64,
    pub value_label: String,
    /// Unix seconds of the run's first call in the period.
    pub started_at: i64,
}

/// A run's usage in the period.
struct Run {
    id: RunId,
    first_ms: i64,
    last_ms: i64,
    tokens: Tokens,
    tool_calls: u64,
    sources: Vec<UsageSource>,
    /// First used first.
    models: Vec<RunModel>,
}

/// One model's part in a run.
struct RunModel {
    name: String,
    total_tokens: u64,
    /// The status of the model's latest call in the run.
    cost_status: CostStatus,
    /// Whether that call's billing route has a known price.
    has_pricing: bool,
}

impl Run {
    fn span_ms(&self) -> i64 {
        self.last_ms - self.first_ms
    }
}

/// A measure notable runs are chosen by, besides length.
struct NotableMeasure {
    kind: NotableKind,
    measure: fn(&Run) -> u64,
    label: fn(u64) -> String,
}

const NOTABLE_MEASURES: [NotableMeasure; 2] = [
    NotableMeasure {
        kind: NotableKind::MostTokens,
        measure: |run| run.tokens.input + run.tokens.output,
        label: |value| {
            let digits = value.to_string();
            let mut grouped = String::new();
            for (index, digit) in digits.chars().enumerate() {
                if index > 0 && (digits.len() - index) % 3 == 0 {
                    grouped.push(',');
                }
                grouped.push(digit);
            }
            format!("{grouped} tokens")
        },
    },
    NotableMeasure {
        kind: NotableKind::MostToolCalls,
        measure: |run| run.tool_calls,
        label: |value| format!("{value} calls"),
    },
];

/// The report over the period's model calls and tool calls (both already limited to the
/// period).
pub fn generate(
    calls: &[ModelCall],
    tool_calls: &[ToolCall],
    query: &ReportQuery<'_>,
) -> UsageReport {
    let wanted = |source: UsageSource| query.source.is_none_or(|only| only == source);
    let calls: Vec<&ModelCall> = calls.iter().filter(|call| wanted(call.source)).collect();
    let tool_calls: Vec<&ToolCall> = tool_calls
        .iter()
        .filter(|call| wanted(call.source))
        .collect();
    if calls.is_empty() {
        return UsageReport {
            days: query.days,
            source: query.source,
            overview: None,
            models: Vec::new(),
            sources: Vec::new(),
            tools: Vec::new(),
            activity: None,
            notable: Vec::new(),
        };
    }

    // Runs, and the model table, in the order they were first used.
    let mut runs: Vec<Run> = Vec::new();
    let mut run_index: HashMap<RunId, usize> = HashMap::new();
    let mut task_of_thread: HashMap<&str, RunId> = HashMap::new();
    let mut models: Vec<ModelUsage> = Vec::new();
    let mut model_index: HashMap<String, usize> = HashMap::new();
    let mut model_runs: Vec<HashSet<RunId>> = Vec::new();
    for call in &calls {
        let run_id = match call.source {
            UsageSource::Conversation | UsageSource::Voice => RunId {
                kind: RunKind::Conversation,
                id: call.thread_id.clone(),
            },
            UsageSource::Task | UsageSource::ScheduledRun => {
                let run_id = RunId {
                    kind: RunKind::Task,
                    id: call
                        .delegation_id
                        .clone()
                        .unwrap_or_else(|| call.thread_id.clone()),
                };
                task_of_thread.insert(call.thread_id.as_str(), run_id.clone());
                run_id
            }
        };
        let short_model = match call.model.rsplit('/').next() {
            Some(name) if !call.model.is_empty() => name.to_string(),
            _ => "unknown".to_string(),
        };
        let has_pricing =
            has_known_pricing(&call.model, &call.billing_provider, &call.billing_base_url);
        let index = *run_index.entry(run_id.clone()).or_insert_with(|| {
            runs.push(Run {
                id: run_id.clone(),
                first_ms: call.occurred_at_ms,
                last_ms: call.occurred_at_ms,
                tokens: Tokens::default(),
                tool_calls: 0,
                sources: Vec::new(),
                models: Vec::new(),
            });
            runs.len() - 1
        });
        let run = &mut runs[index];
        run.first_ms = run.first_ms.min(call.occurred_at_ms);
        run.last_ms = run.last_ms.max(call.occurred_at_ms);
        run.tokens.add(&call.tokens);
        if !run.sources.contains(&call.source) {
            run.sources.push(call.source);
        }
        match run
            .models
            .iter_mut()
            .find(|model| model.name == short_model)
        {
            Some(model) => {
                model.total_tokens += call.tokens.total();
                model.cost_status = call.cost_status;
                model.has_pricing = has_pricing;
            }
            None => run.models.push(RunModel {
                name: short_model.clone(),
                total_tokens: call.tokens.total(),
                cost_status: call.cost_status,
                has_pricing,
            }),
        }

        let index = *model_index.entry(short_model.clone()).or_insert_with(|| {
            models.push(ModelUsage {
                model: short_model.clone(),
                runs: 0,
                api_calls: 0,
                tool_calls: 0,
                tokens: Tokens::default(),
                cost_nanos: 0,
                cost_label: String::new(),
                cost_status: call.cost_status,
                has_pricing: false,
            });
            model_runs.push(HashSet::new());
            models.len() - 1
        });
        let model = &mut models[index];
        model_runs[index].insert(run_id);
        model.api_calls += 1;
        model.tokens.add(&call.tokens);
        model.cost_nanos += call.estimated_cost_nanos.unwrap_or_default();
        model.cost_status = call.cost_status;
        model.has_pricing |= has_pricing;
    }

    // Tool calls by name, by run and by source.
    let mut tools: Vec<ToolUsage> = Vec::new();
    let mut tool_index: HashMap<&str, usize> = HashMap::new();
    let mut source_tool_calls: HashMap<UsageSource, u64> = HashMap::new();
    for call in &tool_calls {
        let index = *tool_index.entry(call.name.as_str()).or_insert_with(|| {
            tools.push(ToolUsage {
                name: call.name.clone(),
                count: 0,
                percentage: 0.0,
            });
            tools.len() - 1
        });
        tools[index].count += 1;
        *source_tool_calls.entry(call.source).or_default() += 1;
        let run_id = match call.source {
            UsageSource::Conversation | UsageSource::Voice => RunId {
                kind: RunKind::Conversation,
                id: call.thread_id.clone(),
            },
            UsageSource::Task | UsageSource::ScheduledRun => task_of_thread
                .get(call.thread_id.as_str())
                .cloned()
                .unwrap_or_else(|| RunId {
                    kind: RunKind::Task,
                    id: call.thread_id.clone(),
                }),
        };
        if let Some(&index) = run_index.get(&run_id) {
            runs[index].tool_calls += 1;
        }
    }
    let total_tool_calls: u64 = tools.iter().map(|tool| tool.count).sum();
    for tool in &mut tools {
        tool.percentage = tool.count as f64 / total_tool_calls as f64 * 100.0;
    }
    // Most calls first; a tie keeps the order of first use.
    tools.sort_by_key(|tool| Reverse(tool.count));

    // A run's tool calls and cost status count under its main model: the one with the most
    // tokens, the first used on a tie.
    let mut models_with_pricing: Vec<String> = Vec::new();
    let mut models_without_pricing: Vec<String> = Vec::new();
    let mut included_cost_runs = 0;
    let mut subscription_cost_runs = 0;
    let mut unknown_cost_runs = 0;
    for run in &runs {
        let mut main_model = &run.models[0];
        for model in &run.models[1..] {
            if model.total_tokens > main_model.total_tokens {
                main_model = model;
            }
        }
        let model = &mut models[model_index[&main_model.name]];
        model.tool_calls += run.tool_calls;
        match main_model.cost_status {
            CostStatus::Included => included_cost_runs += 1,
            CostStatus::Subscription => subscription_cost_runs += 1,
            CostStatus::Unknown => unknown_cost_runs += 1,
            CostStatus::Estimated => {}
        }
        let list = if main_model.has_pricing {
            &mut models_with_pricing
        } else {
            &mut models_without_pricing
        };
        if !list.contains(&main_model.name) {
            list.push(main_model.name.clone());
        }
    }
    models_with_pricing.sort();
    models_without_pricing.sort();
    for (model, runs) in models.iter_mut().zip(&model_runs) {
        model.runs = runs.len() as u64;
        // A subscription has no amount; a known cost from the model's other calls still shows.
        model.cost_label = if model.cost_nanos == 0 && model.cost_status == CostStatus::Subscription
        {
            SUBSCRIPTION_LABEL.to_string()
        } else {
            format_cost_label(model.cost_nanos)
        };
    }
    // Most tokens first, then most runs; a tie keeps the order of first use.
    models.sort_by_key(|model| Reverse((model.tokens.total(), model.runs)));

    // The latest-started run first, as runs are listed.
    let mut ordered: Vec<&Run> = runs.iter().collect();
    ordered.sort_by_key(|run| Reverse(run.first_ms));

    let mut sources: Vec<SourceUsage> = Vec::new();
    for run in &ordered {
        for source in &run.sources {
            if !sources.iter().any(|entry| entry.source == *source) {
                sources.push(SourceUsage {
                    source: *source,
                    runs: 0,
                    api_calls: 0,
                    tool_calls: source_tool_calls.get(source).copied().unwrap_or_default(),
                    tokens: Tokens::default(),
                });
            }
        }
    }
    let mut source_runs: HashMap<UsageSource, HashSet<&RunId>> = HashMap::new();
    for call in &calls {
        let Some(entry) = sources.iter_mut().find(|entry| entry.source == call.source) else {
            continue;
        };
        entry.api_calls += 1;
        entry.tokens.add(&call.tokens);
    }
    for run in &runs {
        for source in &run.sources {
            source_runs.entry(*source).or_default().insert(&run.id);
        }
    }
    for entry in &mut sources {
        entry.runs = source_runs
            .get(&entry.source)
            .map_or(0, |runs| runs.len() as u64);
    }
    sources.sort_by_key(|entry| Reverse(entry.runs));

    // Spans; a run with a single call, or calls at one moment, has none.
    let spans: Vec<i64> = runs
        .iter()
        .filter(|run| run.span_ms() > 0)
        .map(Run::span_ms)
        .collect();
    let active_ms: i64 = spans.iter().sum();
    let average_run_ms = if spans.is_empty() {
        0
    } else {
        active_ms / spans.len() as i64
    };

    let mut tokens = Tokens::default();
    for model in &models {
        tokens.add(&model.tokens);
    }
    let estimated_cost_nanos = models.iter().map(|model| model.cost_nanos).sum();
    let overview = Overview {
        runs: runs.len() as u64,
        api_calls: models.iter().map(|model| model.api_calls).sum(),
        tool_calls: total_tool_calls,
        tokens,
        average_tokens_per_run: tokens.total() as f64 / runs.len() as f64,
        estimated_cost_nanos,
        estimated_cost_label: format_cost_label(estimated_cost_nanos),
        included_cost_runs,
        subscription_cost_runs,
        unknown_cost_runs,
        models_with_pricing,
        models_without_pricing,
        active_seconds: active_ms / MILLIS_PER_SECOND,
        active_time_label: format_duration_compact(active_ms),
        average_run_seconds: average_run_ms / MILLIS_PER_SECOND,
        average_run_label: format_duration_compact(average_run_ms),
        first_used_at: runs
            .iter()
            .map(|run| run.first_ms)
            .min()
            .unwrap_or_default()
            .div_euclid(MILLIS_PER_SECOND),
        last_used_at: runs
            .iter()
            .map(|run| run.last_ms)
            .max()
            .unwrap_or_default()
            .div_euclid(MILLIS_PER_SECOND),
    };

    UsageReport {
        days: query.days,
        source: query.source,
        overview: Some(overview),
        models,
        sources,
        tools,
        activity: Some(activity(&runs, query.utc_offset_seconds)),
        notable: notable_runs(&ordered),
    }
}

/// When runs started, by each run's first call in the period in local time.
fn activity(runs: &[Run], utc_offset_seconds: &dyn Fn(i64) -> i64) -> Activity {
    let mut by_weekday = vec![0; 7];
    let mut by_hour = vec![0; 24];
    let mut active_days: Vec<i64> = Vec::new();
    for run in runs {
        let local = run.first_ms.div_euclid(MILLIS_PER_SECOND) + utc_offset_seconds(run.first_ms);
        let day = local.div_euclid(SECONDS_PER_DAY);
        by_weekday[(day + EPOCH_WEEKDAY).rem_euclid(7) as usize] += 1;
        by_hour[(local.rem_euclid(SECONDS_PER_DAY) / SECONDS_PER_HOUR) as usize] += 1;
        active_days.push(day);
    }
    active_days.sort_unstable();
    active_days.dedup();
    let mut best_streak = 1;
    let mut streak = 1;
    for pair in active_days.windows(2) {
        streak = if pair[1] - pair[0] == 1 {
            streak + 1
        } else {
            1
        };
        best_streak = best_streak.max(streak);
    }
    let busiest = |counts: &[u64]| {
        let mut busiest = 0;
        for (index, count) in counts.iter().enumerate() {
            if *count > counts[busiest] {
                busiest = index;
            }
        }
        busiest
    };
    Activity {
        busiest_weekday: busiest(&by_weekday),
        busiest_hour: busiest(&by_hour),
        by_weekday,
        by_hour,
        active_days: active_days.len() as u64,
        best_streak,
    }
}

/// The longest run, then the run with the most of each measure when it has any; the
/// latest-started of the runs on a tie. `ordered` lists the runs latest-started first.
fn notable_runs(ordered: &[&Run]) -> Vec<NotableRun> {
    let mut longest = ordered[0];
    for run in &ordered[1..] {
        if run.span_ms() > longest.span_ms() {
            longest = run;
        }
    }
    let mut notable = vec![NotableRun {
        kind: NotableKind::LongestRun,
        run: longest.id.clone(),
        value: (longest.span_ms() / MILLIS_PER_SECOND) as u64,
        value_label: format_duration_compact(longest.span_ms()),
        started_at: longest.first_ms.div_euclid(MILLIS_PER_SECOND),
    }];
    for NotableMeasure {
        kind,
        measure,
        label,
    } in NOTABLE_MEASURES
    {
        let mut best = ordered[0];
        for run in &ordered[1..] {
            if measure(run) > measure(best) {
                best = run;
            }
        }
        let value = measure(best);
        if value > 0 {
            notable.push(NotableRun {
                kind,
                run: best.id.clone(),
                value,
                value_label: label(value),
                started_at: best.first_ms.div_euclid(MILLIS_PER_SECOND),
            });
        }
    }
    notable
}

/// A duration for display: "45s", "10m", "1h 30m", "1.5d".
fn format_duration_compact(millis: i64) -> String {
    let seconds = millis as f64 / MILLIS_PER_SECOND as f64;
    if seconds < 60.0 {
        return format!("{seconds:.0}s");
    }
    let minutes = seconds / 60.0;
    if minutes < 60.0 {
        return format!("{minutes:.0}m");
    }
    let hours = minutes / 60.0;
    if hours < 24.0 {
        let whole_hours = hours as u64;
        let remaining_minutes = (minutes % 60.0) as u64;
        return if remaining_minutes > 0 {
            format!("{whole_hours}h {remaining_minutes}m")
        } else {
            format!("{whole_hours}h")
        };
    }
    let days = hours / 24.0;
    format!("{days:.1}d")
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
