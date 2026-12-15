use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageReportParams {
    /// The last this many days, from 1 to 365; 30 when not given.
    #[ts(optional = nullable)]
    pub days: Option<u32>,
    /// Only this source's usage; all of it when not given.
    #[ts(optional = nullable)]
    pub source: Option<UsageSource>,
}

/// What JT's model calls and tool calls came to over a period, by time of use. Counts and
/// costs are JT's own and estimates at list prices; the provider's bill is the record.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageReportResponse {
    pub days: u32,
    pub source: Option<UsageSource>,
    #[ts(type = "number")]
    pub generated_at: i64,
    /// `null` when the period has no model calls; every list is then empty too.
    pub overview: Option<UsageOverview>,
    /// Most tokens first, then most runs.
    pub models: Vec<UsageModel>,
    /// Most runs first.
    pub sources: Vec<UsageSourceSummary>,
    /// Most calls first.
    pub tools: Vec<UsageTool>,
    pub activity: Option<UsageActivity>,
    /// The longest run, then the run with the most tokens and the one with the most tool
    /// calls, when it has any.
    pub notable: Vec<UsageNotableRun>,
}

/// The kind of work usage came from.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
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

/// How sure a cost is.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum UsageCostStatus {
    /// Priced at the provider's list rates.
    Estimated,
    /// Covered by a ChatGPT sign-in; no invoice for the usage.
    Included,
    /// Covered by another provider's subscription sign-in, which is not billed per token.
    Subscription,
    /// No price is known.
    Unknown,
}

/// Token counts in the buckets prices are quoted in.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageTokens {
    /// Input read neither from nor into the prompt cache.
    #[ts(type = "number")]
    pub input: i64,
    #[ts(type = "number")]
    pub cache_read: i64,
    #[ts(type = "number")]
    pub cache_write: i64,
    #[ts(type = "number")]
    pub output: i64,
    /// The reasoning part of the output.
    #[ts(type = "number")]
    pub reasoning: i64,
    /// Input, cache reads, cache writes and output.
    #[ts(type = "number")]
    pub total: i64,
}

/// A run is a conversation (typed or spoken) or a background task with its retries.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageOverview {
    #[ts(type = "number")]
    pub runs: i64,
    #[ts(type = "number")]
    pub api_calls: i64,
    #[ts(type = "number")]
    pub tool_calls: i64,
    /// The model table's sum, auxiliary calls included.
    pub tokens: UsageTokens,
    pub average_tokens_per_run: f64,
    /// The model table's estimated costs added up, in billionths of a US dollar.
    #[ts(type = "number")]
    pub estimated_cost_nanos: i64,
    /// The estimated cost for display; under a cent it shows four decimals, never $0.00.
    pub estimated_cost_label: String,
    /// Runs whose main model a ChatGPT sign-in covers.
    #[ts(type = "number")]
    pub included_cost_runs: i64,
    /// Runs whose main model another provider's subscription sign-in covers, not billed per
    /// token.
    #[ts(type = "number")]
    pub subscription_cost_runs: i64,
    /// Runs whose main model has no known price.
    #[ts(type = "number")]
    pub unknown_cost_runs: i64,
    pub models_with_pricing: Vec<String>,
    pub models_without_pricing: Vec<String>,
    /// The runs' spans in the period added up, each from its first to its last call.
    #[ts(type = "number")]
    pub active_seconds: i64,
    pub active_time_label: String,
    #[ts(type = "number")]
    pub average_run_seconds: i64,
    pub average_run_label: String,
    /// The period's first and last model calls.
    #[ts(type = "number")]
    pub first_used_at: i64,
    #[ts(type = "number")]
    pub last_used_at: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageModel {
    /// The model's name without its provider prefix; "unknown" when it had none.
    pub model: String,
    #[ts(type = "number")]
    pub runs: i64,
    #[ts(type = "number")]
    pub api_calls: i64,
    /// The tool calls of the runs this model was the main model of.
    #[ts(type = "number")]
    pub tool_calls: i64,
    pub tokens: UsageTokens,
    /// The known part of the cost, in billionths of a US dollar; read with `costStatus`.
    #[ts(type = "number")]
    pub cost_nanos: i64,
    pub cost_label: String,
    /// The status of the model's latest call.
    pub cost_status: UsageCostStatus,
    pub has_pricing: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageSourceSummary {
    pub source: UsageSource,
    /// Runs with usage from this source.
    #[ts(type = "number")]
    pub runs: i64,
    #[ts(type = "number")]
    pub api_calls: i64,
    #[ts(type = "number")]
    pub tool_calls: i64,
    pub tokens: UsageTokens,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageTool {
    pub name: String,
    #[ts(type = "number")]
    pub count: i64,
    pub percentage: f64,
}

/// When runs started, by each run's first call in the period, in the user's local time.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageActivity {
    /// Seven counts, Monday first.
    #[ts(type = "Array<number>")]
    pub by_weekday: Vec<i64>,
    /// Twenty-four counts, midnight first.
    #[ts(type = "Array<number>")]
    pub by_hour: Vec<i64>,
    /// The first weekday with the most runs.
    pub busiest_weekday: UsageWeekday,
    /// The first hour with the most runs, 0 to 23.
    pub busiest_hour: u8,
    #[ts(type = "number")]
    pub active_days: i64,
    /// The most consecutive days with a run started.
    #[ts(type = "number")]
    pub best_streak: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum UsageWeekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageNotableRun {
    pub kind: UsageNotableKind,
    pub run: UsageRun,
    /// Seconds for the longest run, input and output tokens, or tool calls.
    #[ts(type = "number")]
    pub value: i64,
    pub value_label: String,
    /// The run's first call in the period.
    #[ts(type = "number")]
    pub started_at: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum UsageNotableKind {
    LongestRun,
    MostTokens,
    MostToolCalls,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct UsageRun {
    pub kind: UsageRunKind,
    /// The conversation's thread id, or the task's delegation id.
    pub id: String,
    /// The conversation's name or title, or the task's instruction; `null` when JT no longer
    /// has it.
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub enum UsageRunKind {
    Conversation,
    Task,
}
