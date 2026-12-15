//! `inbox`: slow thinking lists the user's inbox and dismisses items from it, through the same
//! inbox the HUD reads and dismisses from, under the same rule: waiting work not yet answered or
//! withdrawn stays.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::Path;

use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::invalid_arguments;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const TOOL_NAME: &str = "inbox";
/// Characters of an item's title a list shows.
const TITLE_CHARS: usize = 256;
/// Characters of an item's body a list shows.
const BODY_CHARS: usize = 280;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxArgs {
    action: String,
    #[serde(default)]
    ids: Option<Vec<String>>,
}

fn spec() -> ToolSpec {
    let properties = BTreeMap::from([
        (
            "action".to_string(),
            JsonSchema::string_enum(vec![json!("list"), json!("dismiss")], None),
        ),
        (
            "ids".to_string(),
            JsonSchema::array(
                JsonSchema::string(None),
                Some("For dismiss: the items' ids from list.".to_string()),
            ),
        ),
    ]);
    ToolSpec::Function(FunctionTool {
        name: TOOL_NAME.to_string(),
        description: "List the user's inbox, or dismiss its items by id when the user asks. \
                      Waiting work not yet answered or withdrawn can't be dismissed."
            .to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["action".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

/// The data folder's inbox, which every part of JT in the process shares.
fn inbox_of(codex_home: &Path) -> Inbox {
    Inbox::open(codex_home.join("inbox"))
}

/// The start of `text` on one line: control characters and runs of white space become one
/// space, and at most `limit` characters are kept.
fn excerpt(text: &str, limit: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

/// An item as slow thinking reads it.
fn summary(item: &InboxItem, zone: &str) -> Value {
    json!({
        "id": item.id,
        "kind": item.kind,
        "title": excerpt(&item.title, TITLE_CHARS),
        "body": excerpt(&item.body, BODY_CHARS),
        "created_at": codex_scheduler::local_label(item.created_at, zone),
        "read": item.read,
        "heard": item.delivery == codex_inbox::Delivery::Heard,
        "resolved": item.resolved,
        "delegation_id": item.delegation_id,
        "schedule_id": item.schedule_id,
    })
}

/// Lists the newest `MAX_ITEMS` items as data from the inbox, or dismisses the items named.
fn act(inbox: &Inbox, arguments: &str) -> Result<FunctionToolOutput, FunctionCallError> {
    let args: InboxArgs = parse_arguments(arguments)?;
    let failed = |error: std::io::Error| {
        FunctionCallError::RespondToModel(format!("The inbox could not be read: {error}"))
    };
    let text = match args.action.as_str() {
        "list" => {
            let items = inbox.list().map_err(failed)?;
            if items.is_empty() {
                "[The inbox is empty.]".to_string()
            } else {
                let zone = codex_scheduler::user_zone();
                let shown = items
                    .iter()
                    .take(codex_inbox::MAX_ITEMS)
                    .map(|item| summary(item, &zone))
                    .collect::<Vec<_>>();
                format!(
                    "[The inbox: {} of {} items, most recently changed first.]{}",
                    shown.len(),
                    items.len(),
                    codex_attachments::untrusted::wrap(&Value::Array(shown).to_string())
                )
            }
        }
        "dismiss" => {
            let ids = args.ids.unwrap_or_default();
            if ids.is_empty() {
                return Err(invalid_arguments("dismiss needs ids"));
            }
            if ids.len() > codex_inbox::MAX_ITEMS {
                return Err(invalid_arguments(format!(
                    "at most {} items can be dismissed at once",
                    codex_inbox::MAX_ITEMS
                )));
            }
            if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
                return Err(invalid_arguments("each item can be named once"));
            }
            let dismissed = inbox.dismiss(&ids).map_err(failed)?;
            let not_dismissed = ids
                .iter()
                .filter(|id| !dismissed.contains(id))
                .collect::<Vec<_>>();
            json!({ "dismissed": dismissed, "not_dismissed": not_dismissed }).to_string()
        }
        other => {
            return Err(invalid_arguments(format!(
                "unknown action `{other}`: use list or dismiss"
            )));
        }
    };
    Ok(FunctionToolOutput::from_text(text, Some(true)))
}

pub struct InboxHandler;

impl ToolExecutor<ToolInvocation> for InboxHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        spec()
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(FunctionCallError::RespondToModel(format!(
                    "{TOOL_NAME} handler received unsupported payload"
                )));
            };
            let inbox = inbox_of(invocation.turn.config.codex_home.as_path());
            act(&inbox, arguments).map(boxed_tool_output)
        })
    }
}

impl CoreToolRuntime for InboxHandler {}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
