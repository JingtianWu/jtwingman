//! A goal's judge. After each turn of a goal JT drives itself, one call on JT's reasoning model,
//! with no tools, reads the goal, its completion contract and the executor's latest reply, and
//! decides whether the goal is done, blocked, still open, or waiting. The call runs on a thread of
//! its own, started as the background agents start their tasks' threads. Every failure, of the
//! call or of its reply, leaves the goal open and says so, so that the goal's loop can pause after
//! too many in a row.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use codex_executor::GoalContract;
use codex_executor::GoalJudge;
use codex_executor::GoalVerdict;
use codex_executor::GoalWait;
use codex_executor::Judgement;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_protocol::ThreadId;
use codex_protocol::models::BaseInstructions;
use codex_protocol::models::BaseInstructionsProvenance;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
use futures::StreamExt;
use serde_json::Map;
use serde_json::Value;

use crate::agent::AgentControl;
use crate::client_common::Prompt;
use crate::client_common::ResponseEvent;
use crate::codex_thread::CodexThread;
use crate::config::Config;
use crate::responses_metadata::CodexResponsesRequestKind;
use crate::thread_manager::StartThreadOptions;

/// How long the judge's model may take to answer.
const JUDGE_TIMEOUT: Duration = Duration::from_secs(30);
/// The judge's answer budget: reasoning models spend hidden tokens before the one-line verdict.
const JUDGE_MAX_OUTPUT_TOKENS: u64 = 4096;
/// How much of the goal the judge reads.
const GOAL_CHARS: usize = 2000;
/// How much of the executor's latest reply the judge reads.
const RESPONSE_CHARS: usize = 4000;
/// How much of the completion contract the judge reads.
const CONTRACT_CHARS: usize = 2500;
/// The auxiliary job the judge's calls are counted under.
const JUDGE_TASK: &str = "goal_judge";
/// How much of an unreadable answer its reason quotes.
const UNREADABLE_CHARS: usize = 200;

/// The judge JT's host supplies to the executors: a verdict call on the conversation's reasoning
/// model, on an ephemeral thread under the conversation's.
pub(crate) struct GoalJudgeAgent {
    agent_control: AgentControl,
    parent: ThreadId,
    config: Config,
}

impl GoalJudgeAgent {
    pub(crate) fn new(
        agent_control: AgentControl,
        parent: ThreadId,
        conversation: &Config,
    ) -> Self {
        let mut config = conversation.clone();
        config.base_instructions = Some(codex_prompts::goal::judge_system().to_string());
        // The judge's thread is JT's own work, not a conversation the user keeps.
        config.ephemeral = true;
        Self {
            agent_control,
            parent,
            config,
        }
    }

    /// This judge for the runs of schedule `schedule_id`: its calls count under the schedule,
    /// with the run's other usage.
    pub(crate) fn for_schedule(mut self, schedule_id: String) -> Self {
        self.config.worker_schedule_id = Some(schedule_id);
        self
    }

    /// Asks the judge's model `user` under the instructions `system`, for delegation
    /// `delegation_id`'s goal, on a thread of its own that ends with the answer; the answer's
    /// text. The call's usage counts under the delegation, the conversation and, for a scheduled
    /// run, its schedule.
    async fn ask(
        &self,
        delegation_id: &str,
        system: String,
        user: String,
    ) -> Result<String, AskError> {
        let mut config = self.config.clone();
        config.worker_delegation_id = Some(delegation_id.to_string());
        let started = self
            .agent_control
            .start_internal_thread(
                StartThreadOptions {
                    session_source: Some(SessionSource::Internal(InternalSessionSource::GoalJudge)),
                    ..StartThreadOptions::new(config)
                },
                self.parent,
            )
            .await
            .map_err(|error| AskError::Unavailable(error.to_string()))?;
        let answer =
            tokio::time::timeout(JUDGE_TIMEOUT, ask_on(&started.thread, system, user)).await;
        self.agent_control
            .end_internal_thread(started.thread_id, &started.thread)
            .await;
        match answer {
            Ok(answer) => answer.map_err(AskError::Failed),
            Err(_) => Err(AskError::Failed(format!(
                "no answer within {} seconds",
                JUDGE_TIMEOUT.as_secs()
            ))),
        }
    }
}

impl GoalJudge for GoalJudgeAgent {
    fn judge<'a>(
        &'a self,
        delegation_id: &'a str,
        goal: &'a str,
        contract: &'a GoalContract,
        last_response: &'a str,
    ) -> Pin<Box<dyn Future<Output = Judgement> + Send + 'a>> {
        // The time now in the user's time zone.
        let now = match iana_time_zone::get_timezone() {
            Ok(zone) => format!(
                "{} {zone}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            ),
            Err(_) => format!("{} Etc/UTC", chrono::Utc::now().format("%Y-%m-%d %H:%M:%S")),
        };
        Box::pin(async move {
            judge(goal, contract, last_response, &now, |system, user| {
                self.ask(delegation_id, system, user)
            })
            .await
        })
    }
}

/// Why the judge's model gave no answer.
#[derive(Debug)]
pub(crate) enum AskError {
    /// The judge's thread could not start.
    Unavailable(String),
    /// The call failed or did not finish.
    Failed(String),
}

/// Judges `last_response` against `goal` and its `contract` at `current_time`, asking the model
/// with `ask` (instructions, then the question). Failures leave the goal open.
pub(crate) async fn judge<F, Fut>(
    goal: &str,
    contract: &GoalContract,
    last_response: &str,
    current_time: &str,
    ask: F,
) -> Judgement
where
    F: FnOnce(String, String) -> Fut,
    Fut: Future<Output = Result<String, AskError>>,
{
    if last_response.trim().is_empty() {
        return open("empty response (nothing to evaluate)".to_string());
    }
    let goal = truncate(goal, GOAL_CHARS);
    let response = truncate(last_response, RESPONSE_CHARS);
    let question = if contract.is_empty() {
        codex_prompts::goal::judge_user(&goal, &response, current_time)
    } else {
        codex_prompts::goal::judge_user_contract(
            &goal,
            &truncate(&contract.block(), CONTRACT_CHARS),
            &response,
            current_time,
        )
    };
    match ask(codex_prompts::goal::judge_system().to_string(), question).await {
        Ok(answer) => parse_verdict(&answer),
        Err(AskError::Unavailable(error)) => Judgement {
            transport_failed: true,
            ..open(format!("goal judge unavailable: {error}"))
        },
        Err(AskError::Failed(error)) => Judgement {
            transport_failed: true,
            ..open(format!("judge error: {error}"))
        },
    }
}

/// Reads the judge's answer: a JSON object with its verdict and reason, or the older shape with
/// `done`. An unreadable answer, or an unknown verdict, leaves the goal open; a wait with nothing
/// to wait on is a continue.
pub(crate) fn parse_verdict(answer: &str) -> Judgement {
    if answer.is_empty() {
        return unreadable("judge returned empty response".to_string());
    }
    let Some(data) = json_object(answer) else {
        return unreadable(format!(
            "judge reply was not JSON: {:?}",
            truncate(answer, UNREADABLE_CHARS)
        ));
    };
    let reason = match data.get("reason") {
        Some(Value::String(reason)) => reason.trim().to_string(),
        Some(reason) if truthy(reason) => reason.to_string(),
        _ => String::new(),
    };
    let reason = if reason.is_empty() {
        "no reason provided".to_string()
    } else {
        reason
    };
    let verdict = match data.get("verdict") {
        Some(Value::String(verdict)) => verdict.trim().to_lowercase(),
        _ => {
            let done = match data.get("done") {
                Some(Value::String(done)) => {
                    matches!(
                        done.trim().to_lowercase().as_str(),
                        "true" | "yes" | "1" | "done"
                    )
                }
                Some(done) => truthy(done),
                None => false,
            };
            if done { "done" } else { "continue" }.to_string()
        }
    };
    let verdict = match verdict.as_str() {
        "done" => GoalVerdict::Done,
        "blocked" => GoalVerdict::Blocked,
        "wait" => match wait_target(&data) {
            Some(target) => GoalVerdict::Wait(target),
            None => {
                return open(format!(
                    "{reason} (wait verdict had no target — continuing)"
                ));
            }
        },
        _ => GoalVerdict::Continue,
    };
    Judgement {
        verdict,
        reason,
        parse_failed: false,
        transport_failed: false,
    }
}

/// What a wait verdict waits on: a process's session first, since it also ends on the process's
/// own signal, then a process, then a time.
fn wait_target(data: &Map<String, Value>) -> Option<GoalWait> {
    let session = ["wait_on_session", "session_id", "wait_session"]
        .into_iter()
        .filter_map(|key| data.get(key))
        .find(|value| truthy(value));
    if let Some(Value::String(session)) = session
        && !session.trim().is_empty()
    {
        return Some(GoalWait::Session(session.trim().to_string()));
    }
    if let Some(pid) = first_positive(data, &["wait_on_pid", "pid", "wait_pid"]) {
        return Some(GoalWait::Pid(pid));
    }
    first_positive(data, &["wait_for_seconds", "seconds", "wait_seconds"]).map(GoalWait::Seconds)
}

/// The first of `keys` whose value is a positive whole number.
fn first_positive(data: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .filter_map(|key| data.get(*key))
        .find_map(positive_integer)
}

/// `value` as a positive whole number: a number (its whole part), a string of one, or `true`.
fn positive_integer(value: &Value) -> Option<u64> {
    let number = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float.trunc() as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }?;
    u64::try_from(number).ok().filter(|number| *number > 0)
}

/// The JSON object in the judge's answer: the whole answer, within a code fence or not, else the
/// first `{…}` in it.
fn json_object(answer: &str) -> Option<Map<String, Value>> {
    let mut text = answer.trim();
    if text.starts_with("```") {
        text = text.trim_matches('`');
        // Leaves out the fence's language tag.
        if let Some(newline) = text.find('\n') {
            text = &text[newline + 1..];
        }
    }
    let value = match serde_json::from_str::<Value>(text) {
        Ok(value) => value,
        Err(_) => {
            let start = text.find('{')?;
            let end = start + text[start..].find('}')?;
            serde_json::from_str::<Value>(&text[start..=end]).ok()?
        }
    };
    match value {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Whether `value` counts as set: not null, false, zero or empty.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
    }
}

/// A verdict that leaves the goal open, for `reason`.
fn open(reason: String) -> Judgement {
    Judgement {
        verdict: GoalVerdict::Continue,
        reason,
        parse_failed: false,
        transport_failed: false,
    }
}

/// A verdict that leaves the goal open because the judge's answer could not be read.
fn unreadable(reason: String) -> Judgement {
    Judgement {
        parse_failed: true,
        ..open(reason)
    }
}

/// `text` cut to `limit` characters, marked when cut.
fn truncate(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}… [truncated]", &text[..end]),
        None => text.to_string(),
    }
}

/// Asks `question` under `system` with one request on `thread`'s model; the answer's text.
async fn ask_on(thread: &CodexThread, system: String, question: String) -> Result<String, String> {
    let session = &thread.session;
    let turn = session
        .new_default_turn()
        .await
        .map_err(|error| error.to_string())?;
    // Its instructions and one question, with no tools.
    let question: ConversationEntry = NewEntry::new(EntryBody::Message(MessageEntry {
        role: MessageRole::User,
        content: vec![EntryContent::Text { text: question }],
        phase: None,
        signature: None,
    }))
    .recorded(crate::history_entries::turn_origin(&turn));
    let prompt = Prompt {
        input: vec![question],
        base_instructions: BaseInstructions {
            text: system,
            provenance: Some(BaseInstructionsProvenance::Custom),
        },
        max_output_tokens: Some(
            turn.model_info()
                .max_output_tokens
                .and_then(|tokens| u64::try_from(tokens).ok())
                .filter(|tokens| *tokens > 0)
                .unwrap_or(JUDGE_MAX_OUTPUT_TOKENS)
                .min(JUDGE_MAX_OUTPUT_TOKENS),
        ),
        ..Default::default()
    };
    let metadata = turn.turn_metadata_state.to_responses_metadata(
        session.installation_id.clone(),
        session.current_window_id().await,
        CodexResponsesRequestKind::Turn,
    );
    let mut client = session.services.model_client.new_session();
    let mut stream = client
        .stream(
            &prompt,
            turn.model_info(),
            &turn.session_telemetry,
            turn.reasoning_effort().cloned(),
            turn.reasoning_summary(),
            turn.config.service_tier.clone(),
            &metadata,
            &codex_rollout_trace::InferenceTraceContext::disabled(),
        )
        .await
        .map_err(|error| error.to_string())?;
    let mut text = String::new();
    loop {
        match stream.next().await {
            None => return Err("the model stopped without a complete answer".to_string()),
            Some(Err(error)) => return Err(error.to_string()),
            Some(Ok(ResponseEvent::OutputItemDone(entry))) => {
                if let Some(message) =
                    crate::stream_events_utils::last_assistant_message_from_body(&entry.body)
                {
                    text.push_str(&message);
                }
            }
            Some(Ok(ResponseEvent::Completed { token_usage, .. })) => {
                if let Some(usage) = &token_usage {
                    session.record_model_usage(
                        &turn,
                        &crate::history_entries::turn_origin(&turn),
                        usage,
                        client.usage_route(),
                        Some(JUDGE_TASK),
                    );
                }
                return Ok(text);
            }
            Some(Ok(_)) => {}
        }
    }
}

#[cfg(test)]
#[path = "goal_judge_tests.rs"]
mod tests;
