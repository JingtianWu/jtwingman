use crate::context::CurrentTimeReminder;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use chrono::Local;
use chrono::NaiveDateTime;
use chrono::Timelike;
use codex_protocol::tool_call::ToolResultEntry;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::NamespaceTool;
use codex_tools::ToolName;
use codex_tools::ToolNamespace;
use codex_tools::ToolSpec;
use serde_json::Value as JsonValue;
use serde_json::json;
use std::collections::BTreeMap;
use std::ops::Range;

const NAMESPACE: &str = "clock";
const TOOL_NAME: &str = "curr_time";

/// The local hours, from midnight, in which a day the user names relative to today, such as
/// "明天" or "tomorrow", may count from the day that has just begun, so JT asks which day they
/// mean before it proposes a schedule.
pub(crate) const DAY_QUESTION_HOURS: Range<u32> = 0..4;

/// The day question's window, as the clock states it and the schedule guidance names it.
pub(crate) fn day_question_window() -> String {
    format!(
        "between {:02}:00 and {:02}:00 local time",
        DAY_QUESTION_HOURS.start, DAY_QUESTION_HOURS.end
    )
}

/// The time now: the user's local time with its zone, UTC for reference, and, within the day
/// question's window, that it is.
fn clock_text(utc: &CurrentTimeReminder, local: NaiveDateTime, zone: &str) -> String {
    let mut text = format!(
        "Current time: {} ({zone})\nReference UTC: {}",
        local.format("%A %Y-%m-%d %H:%M"),
        utc.formatted_time(),
    );
    if DAY_QUESTION_HOURS.contains(&local.hour()) {
        text.push_str(&format!("\nIt is {}.", day_question_window()));
    }
    text
}

struct CurrentTimeOutput {
    utc: CurrentTimeReminder,
    local: NaiveDateTime,
    zone: String,
}

impl CurrentTimeOutput {
    /// The time `now` as the user's clock shows it, in the zone the system names, or UTC when
    /// it names none.
    fn new(now: chrono::DateTime<chrono::Utc>) -> Self {
        let (local, zone) = match iana_time_zone::get_timezone() {
            Ok(zone) => (now.with_timezone(&Local).naive_local(), zone),
            Err(_) => (now.naive_utc(), "Etc/UTC".to_string()),
        };
        Self {
            utc: CurrentTimeReminder::new(now),
            local,
            zone,
        }
    }

    fn text(&self) -> String {
        clock_text(&self.utc, self.local, &self.zone)
    }
}

impl ToolOutput for CurrentTimeOutput {
    fn log_output(&self) -> String {
        self.text()
    }

    fn success_for_logging(&self) -> bool {
        true
    }

    fn to_result(&self, call_id: &str, payload: &ToolPayload) -> ToolResultEntry {
        FunctionToolOutput::from_text(self.text(), Some(true)).to_result(call_id, payload)
    }

    fn code_mode_result(&self, _payload: &ToolPayload) -> JsonValue {
        json!({
            "current_time": self.utc.formatted_time(),
        })
    }
}

pub struct CurrentTimeHandler;

impl ToolExecutor<ToolInvocation> for CurrentTimeHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::namespaced(NAMESPACE, TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Namespace(ToolNamespace {
            name: NAMESPACE.to_string(),
            description: "Tools for reading and waiting on time.".to_string(),
            tools: vec![NamespaceTool::Function(FunctionTool {
                name: TOOL_NAME.to_string(),
                description: "Return the current time: the user's local time with its time \
                              zone, and UTC."
                    .to_string(),
                strict: false,
                deferred: false,
                parameters: JsonSchema::object(
                    BTreeMap::new(),
                    /*required*/ None,
                    /*additional_properties*/ Some(false.into()),
                ),
                output_schema: Some(json!({
                    "type": "object",
                    "properties": {
                        "current_time": {
                            "type": "string",
                            "description": "Current UTC time formatted as YYYY-MM-DD HH:MM:SS UTC."
                        }
                    },
                    "required": ["current_time"],
                    "additionalProperties": false
                })),
            })],
        })
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            if !matches!(invocation.payload, ToolPayload::Function { .. }) {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{TOOL_NAME} handler received unsupported payload"
                )));
            }

            let current_time = invocation
                .session
                .services
                .time_provider
                .current_time(invocation.session.thread_id)
                .await
                .map_err(|err| {
                    FunctionCallError::Fatal(format!("failed to read current time: {err:#}"))
                })?;
            Ok(boxed_tool_output(CurrentTimeOutput::new(current_time)))
        })
    }
}

impl CoreToolRuntime for CurrentTimeHandler {}

#[cfg(test)]
#[path = "current_time_tests.rs"]
mod tests;
