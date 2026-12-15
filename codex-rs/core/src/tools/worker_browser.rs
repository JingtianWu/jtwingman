//! JT's own checks on a `browser_use` task's browser calls: only the actions a browser task needs; JT's own Chrome unless the task was
//! given the user's Chrome; and, in either, only tabs the task opened, which it never brings to
//! the front (tabs it opens in the user's Chrome open behind the user's). After the user approves
//! a draft, the task types, fills, selects and answers prompts only with the draft's text, and
//! pastes nothing, until its next confirmation or the review's expiry.

use std::collections::BTreeMap;

use codex_protocol::mcp::CallToolResult;
use serde_json::Value;

use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::handlers::request_confirmation::ApprovedDraft;
use crate::tools::worker_gate::NOT_THE_APPROVED_DRAFT;
use crate::tools::worker_gate::PASTE_UNDER_A_DRAFT;

/// The browser profile that is the user's own Chrome.
pub(crate) const USERS_CHROME: &str = "user";
/// JT's own Chrome, the browser's default profile.
const JTS_CHROME: &str = "jt";

/// The browser's actions a task may take. Left out: `focus` (it brings a tab to the front),
/// starting and stopping the browser, its profiles and their import, emulation, the console and
/// network logs, and uploads, which send the user's files away.
const ACTIONS: &[&str] = &[
    "tabs",
    "open",
    "navigate",
    "close",
    "snapshot",
    "text",
    "screenshot",
    "dialog",
    "act",
    "pdf",
    "download",
    "waitfordownload",
];

/// Actions that need no tab of the task's own.
const TABLESS_ACTIONS: &[&str] = &["tabs", "open"];

/// What `act` may not do: run the page's JavaScript, resize the window, or act by coordinates.
const LEFT_OUT_ACT_KINDS: &[&str] = &["evaluate", "resize", "clickCoords", "drag"];

/// Why a `browser_use` task's call may not run, if it may not.
pub(crate) fn refusal(
    arguments: &Value,
    users_chrome: bool,
    own_tabs: &BTreeMap<String, String>,
) -> Option<String> {
    let action = arguments["action"].as_str().unwrap_or_default();
    if !ACTIONS.contains(&action) {
        return Some(format!("A browser task cannot use action={action}."));
    }
    match (users_chrome, arguments["profile"].as_str()) {
        (true, Some(USERS_CHROME)) | (false, None | Some(JTS_CHROME)) => {}
        (true, _) => {
            return Some(
                "This task works in the user's own Chrome: pass profile=\"user\".".to_string(),
            );
        }
        (false, _) => {
            return Some(
                "This task works in JT's own Chrome, not the user's: pass profile=\"jt\"."
                    .to_string(),
            );
        }
    }
    let kinds = act_kinds(arguments);
    if let Some(kind) = kinds.iter().find(|kind| LEFT_OUT_ACT_KINDS.contains(kind)) {
        return Some(format!("A browser task cannot use act kind={kind}."));
    }
    if TABLESS_ACTIONS.contains(&action) {
        return None;
    }
    // Only `act` consumes request.targetId, and an explicit nested value wins even
    // when it is null or empty. Other actions use only the top-level target.
    let tab = if action == "act" {
        arguments["request"]
            .get("targetId")
            .unwrap_or(&arguments["targetId"])
    } else {
        &arguments["targetId"]
    };
    match tab.as_str().map(str::trim) {
        Some(tab) if own_tabs.contains_key(tab) => None,
        _ => Some(
            "A browser task works only in tabs it opened: open one with action=open and pass \
             its targetId."
                .to_string(),
        ),
    }
}

/// The act kinds a call carries, a batch's included.
fn act_kinds(arguments: &Value) -> Vec<&str> {
    let mut kinds = Vec::new();
    let mut pending = vec![arguments, &arguments["request"]];
    while let Some(act) = pending.pop() {
        kinds.extend(act["kind"].as_str().map(str::trim));
        pending.extend(act["actions"].as_array().into_iter().flatten());
    }
    kinds
}

/// Why a `browser_use` task's call may not enter its text while the user's approval of `draft`
/// holds at `now` (Unix milliseconds): text it types, inserts, fills, selects or gives a prompt
/// dialog that is not one of the draft's field values, a trailing line break aside; or a paste,
/// whose text JT cannot see. An approval that no longer holds covers nothing.
pub(crate) fn draft_refusal(
    arguments: &Value,
    draft: Option<&ApprovedDraft>,
    now: i64,
) -> Option<String> {
    let draft = draft.filter(|draft| draft.holds_at(now))?;
    if entered_texts(arguments)
        .iter()
        .any(|text| !draft.covers(text))
    {
        return Some(NOT_THE_APPROVED_DRAFT.to_string());
    }
    pastes(arguments).then(|| PASTE_UNDER_A_DRAFT.to_string())
}

/// Whether a call's act pastes, a batch's included: a press of Command-V or Control-V.
fn pastes(arguments: &Value) -> bool {
    acts(arguments).iter().any(|act| {
        act["kind"].as_str().map(str::trim) == Some("press")
            && act["key"].as_str().is_some_and(|chord| {
                let keys: Vec<String> = chord
                    .split('+')
                    .map(|key| key.trim().to_lowercase())
                    .collect();
                keys.iter().any(|key| key == "v")
                    && keys.iter().any(|key| {
                        matches!(
                            key.as_str(),
                            "meta" | "cmd" | "control" | "ctrl" | "controlormeta"
                        )
                    })
            })
    })
}

/// The acts a call runs, a batch's included.
fn acts(arguments: &Value) -> Vec<Value> {
    let mut acts = Vec::new();
    if arguments["action"] != "act" {
        return acts;
    }
    let Some(request) = act_request(arguments) else {
        return acts;
    };
    let mut pending = vec![request];
    while let Some(act) = pending.pop() {
        pending.extend(act["actions"].as_array().into_iter().flatten().cloned());
        acts.push(act);
    }
    acts
}

/// The keys of an act that the browser also takes beside `request`, at the call's top level.
const ACT_KEYS: &[&str] = &[
    "kind",
    "actions",
    "stopOnError",
    "targetId",
    "ref",
    "doubleClick",
    "button",
    "modifiers",
    "x",
    "y",
    "text",
    "submit",
    "slowly",
    "key",
    "delayMs",
    "startRef",
    "endRef",
    "values",
    "fields",
    "width",
    "height",
    "timeMs",
    "textGone",
    "selector",
    "url",
    "loadState",
    "fn",
    "timeoutMs",
];

/// The act an `act` call runs, as the browser builds it: the nested `request`, with each act key
/// it lacks taken from the top level, except that only the tab crosses when the two name
/// different kinds. A call with neither a request nor a top-level kind runs no act.
fn act_request(arguments: &Value) -> Option<Value> {
    let mut request = match &arguments["request"] {
        Value::Object(request) => request.clone(),
        Value::Array(_) => serde_json::Map::new(),
        _ if arguments["kind"]
            .as_str()
            .is_some_and(|kind| !kind.trim().is_empty()) =>
        {
            serde_json::Map::new()
        }
        _ => return None,
    };
    let mismatched_kind = matches!(
        (&request.get("kind"), &arguments["kind"]),
        (Some(Value::String(nested)), Value::String(top)) if nested != top
    );
    for key in ACT_KEYS {
        if request.contains_key(*key) || (mismatched_kind && *key != "targetId") {
            continue;
        }
        if let Some(value) = arguments.get(*key) {
            request.insert((*key).to_string(), value.clone());
        }
    }
    Some(Value::Object(request))
}

/// The text a call enters: what its acts' `type` and `insertText` type, the text `fill` puts in
/// its fields and the options `select` chooses, a batch's included; and the text a prompt dialog
/// is answered with. A checkbox's true or false is no text.
fn entered_texts(arguments: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    if arguments["action"] == "dialog" {
        texts.extend(arguments["promptText"].as_str().map(str::to_string));
    }
    for act in acts(arguments) {
        match act["kind"].as_str().map(str::trim) {
            Some("type" | "insertText") => {
                texts.extend(act["text"].as_str().map(str::to_string));
            }
            Some("fill") => {
                for field in act["fields"].as_array().into_iter().flatten() {
                    match &field["value"] {
                        Value::String(text) => texts.push(text.clone()),
                        Value::Number(number) => texts.push(number.to_string()),
                        _ => {}
                    }
                }
            }
            Some("select") => {
                texts.extend(
                    act["values"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string),
                );
            }
            _ => {}
        }
    }
    texts
}

/// The names a tab the call opened goes by, from its result.
pub(crate) fn opened_tab(arguments: &Value, result: &CallToolResult) -> BTreeMap<String, String> {
    if arguments["action"] != "open" || result.is_error == Some(true) {
        return BTreeMap::new();
    }
    let tab = result.structured_content.clone().or_else(|| {
        result
            .content
            .iter()
            .filter_map(|block| block["text"].as_str())
            .find_map(|text| serde_json::from_str::<Value>(text).ok())
    });
    let Some(tab) = tab else {
        return BTreeMap::new();
    };
    let Some(target) = tab["targetId"].as_str() else {
        return BTreeMap::new();
    };
    ["targetId", "suggestedTargetId", "tabId", "label"]
        .into_iter()
        .filter_map(|key| {
            tab[key]
                .as_str()
                .map(|alias| (alias.to_string(), target.to_string()))
        })
        .collect()
}

/// Runs JT's checks on a `browser_use` task's browser call before it runs.
pub(crate) async fn before_call(invocation: &mut ToolInvocation) -> Result<(), FunctionCallError> {
    let ToolPayload::Function { arguments } = &mut invocation.payload else {
        return Ok(());
    };
    let mut parsed: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let task = invocation.session.worker_task().await;
    let own_tabs = task.own_tabs;
    if let Some(reason) = refusal(
        &parsed,
        invocation.turn.config.worker_users_chrome,
        &own_tabs,
    )
    .or_else(|| {
        draft_refusal(
            &parsed,
            task.approved_draft.as_ref(),
            codex_executor::now_millis(),
        )
    }) {
        return Err(FunctionCallError::RespondToModel(reason));
    }
    // Never let the service's configurable default choose a different browser.
    parsed["profile"] = Value::from(if invocation.turn.config.worker_users_chrome {
        USERS_CHROME
    } else {
        JTS_CHROME
    });
    pin_targets(&mut parsed, &own_tabs);
    *arguments = parsed.to_string();
    Ok(())
}

/// Labels can be reassigned by other tasks. Dispatch the identity returned by `open`,
/// including for explicit targets inside a batch, rather than resolving a label again.
fn pin_targets(arguments: &mut Value, own_tabs: &BTreeMap<String, String>) {
    if let Some(target) = arguments["targetId"].as_str()
        && let Some(canonical) = own_tabs.get(target.trim())
    {
        arguments["targetId"] = Value::from(canonical.clone());
    }
    if let Some(request) = arguments.get_mut("request") {
        pin_targets(request, own_tabs);
    }
    if let Some(actions) = arguments.get_mut("actions").and_then(Value::as_array_mut) {
        for action in actions {
            pin_targets(action, own_tabs);
        }
    }
}

/// Keeps the tab a `browser_use` task's call opened as the task's own.
pub(crate) async fn after_call(session: &Session, arguments: &str, result: &CallToolResult) {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let tab = opened_tab(&arguments, result);
    if !tab.is_empty() {
        session.add_worker_tab(tab).await;
    }
}

#[cfg(test)]
#[path = "worker_browser_tests.rs"]
mod tests;
