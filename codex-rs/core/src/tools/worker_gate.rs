//! JT's own checks on a background agent's calls, whatever its model decides: no call targets JT
//! itself; destructive system shortcuts never reach the desktop driver; input that brings an app
//! to the front, or types a line break that may send or submit, waits for the user; after the
//! user approves a draft, only its text is entered until the task's next confirmation or the
//! review's expiry; an action whose call timed out is reported with an unknown outcome and never
//! replayed; each action is in the task's journal before it is sent; no action is sent while the
//! user has paused the task, or after a resume before it has looked again; a task completes only
//! after it has looked at the result of its last action; and while JT.app is closed nothing is
//! sent to its desktop driver, and an action cut off when JT.app goes has an unknown outcome.

use std::collections::BTreeSet;
use std::sync::Arc;

use codex_executor::ActionJournal;
use codex_executor::ActionOutcome;
use codex_history::entry::EntryBody;
use codex_protocol::mcp::CallToolResult;
use codex_protocol::tool_call::ToolResultEntry;
use codex_tools::ToolName;
use serde_json::Value;

use crate::config::Config;
use crate::desktop_driver;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::tools::app_scope;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::handlers::request_confirmation;
use crate::tools::handlers::request_confirmation::ApprovedDraft;
use crate::tools::handlers::request_confirmation::AuthorizationClass;
use crate::tools::thinking_modes::BROWSER_SERVER;
use crate::tools::thinking_modes::CUA_DRIVER_SERVER;
use crate::tools::thinking_modes::ThinkingMode;
use crate::tools::thinking_modes::WorkerProfile;

#[path = "worker_gate_browser.rs"]
mod browser;
#[path = "worker_gate_front.rs"]
mod front;
#[path = "worker_gate_reads.rs"]
mod reads;

use front::Front;
use front::FrontTarget;
use reads::ElementToken;
use reads::element_token;
use reads::forget_reads;
use reads::is_menu_role;
use reads::note_read;
use reads::read_row_is_menu;
use reads::remember_read;

/// How the output of an action whose outcome is unknown begins.
pub(crate) const OUTCOME_UNKNOWN: &str = "Outcome unknown:";

/// What the model reads for a call not sent because JT.app, which runs the desktop driver, is
/// closed. Nothing happened, so the call can be made again once JT.app is open.
pub(crate) const JT_APP_CLOSED: &str = "JT.app is closed, so the desktop driver it runs is out of \
     reach and this was not sent; nothing changed. Finish with needs_input, saying the task \
     needs JT.app open; it can be retried then.";

/// The hand-off of a `computer_use` task that starts while JT.app, which runs its desktop
/// driver, is closed.
pub(crate) const JT_APP_CLOSED_AT_START: &str = "JT.app is closed, so the desktop driver it runs \
     is out of reach and the task has not started; nothing changed. Open JT.app, then continue \
     or retry the task.";

/// What the model reads for text that is not the draft the user approved.
pub(crate) const NOT_THE_APPROVED_DRAFT: &str = "This text is not the draft the user approved, so \
     it was not sent. Enter each field's approved text exactly, in one piece, or call \
     request_confirmation again with the new draft.";

/// What the model reads for a paste while the user's approval of a draft holds.
pub(crate) const PASTE_UNDER_A_DRAFT: &str = "A paste enters whatever is on the clipboard, which \
     JT cannot check against the draft the user approved, so it was not sent. Enter each field's \
     approved text exactly instead.";

/// What the model reads for keys it asked the driver to send even while the Mac is locked.
pub(crate) const LOCKED_INPUT_REFUSED: &str = "JT never types while the Mac is locked, so this \
     was not sent. Leave out locked_input.";

/// The hand-off of a `computer_use` task that would start while the Mac is locked or showing the
/// screen saver, when the driver sends input to the lock screen and so refuses it.
pub(crate) const MAC_LOCKED_AT_START: &str = "The Mac is locked or showing the screen saver, so \
     the desktop cannot be used and the task has not started; nothing changed. Unlock the Mac, \
     then continue.";

/// The hand-off of a `computer_use` task under way whose next step would come while the Mac is
/// locked or showing the screen saver.
pub(crate) const MAC_LOCKED: &str = "The Mac is locked or showing the screen saver, so the \
     desktop cannot be used and the task took no further step. Unlock the Mac, then continue.";

/// What the model reads when the user did not allow an app to come to the front, and for the
/// calls that would ask again before the task has tried a background way.
pub(crate) const FRONT_REJECTED: &str = "The user did not allow bringing the app to the front, so \
     this was not run. Try a background way first: send the input to the app's pid without \
     delivery_mode foreground or bring_to_front, or use browser_action to open a page in a \
     browser. JT asks the user again only after that.";

/// How a failed call's output begins when the driver's client, not the driver, gave the error.
const CLIENT_ERROR: &str = "tool call error:";

/// Why a task's `completed` became `failed`.
pub(crate) const UNVERIFIED_COMPLETION: &str =
    "Completion could not be verified: nothing was observed after the last action.";

/// Destructive system shortcuts, in macOS key names: emptying the trash, deleting immediately,
/// locking the screen and logging out, and the other platforms' equivalents. Windows's `win+L` is
/// not among them: on macOS the driver reads `win` as Command, and Command-L is ordinary.
const BLOCKED_KEY_COMBINATIONS: &[&[&str]] = &[
    &["cmd", "shift", "backspace"],
    &["cmd", "option", "backspace"],
    &["cmd", "ctrl", "q"],
    &["cmd", "shift", "q"],
    &["cmd", "option", "shift", "q"],
    &["ctrl", "option", "backspace"],
    &["option", "f4"],
];

/// Key names a batch also accepts as tools, with an optional explicit key.
const KEY_STEPS: &[&str] = &[
    "return",
    "enter",
    "tab",
    "escape",
    "esc",
    "space",
    "backspace",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];
/// The driver's tools that press keys.
const KEY_TOOLS: &[&str] = &["hotkey", "press_key", "press", "key", "keypress"];
/// The driver's tools that type or set text.
const TEXT_TOOLS: &[&str] = &["type_text", "type_text_chars", "type", "set_value", "set"];
/// The driver's argument that sends keys while the Mac is locked, past its own refusal.
const LOCKED_INPUT: &str = "locked_input";
/// The arguments that name an app other than by its pid.
const APP_ARGUMENTS: &[&str] = &["bundle_id", "app", "app_name"];
/// What `launch_app` can hand the app beyond launching it: files and URLs to open, process
/// arguments and a WebKit inspector port, any of which can make it run something.
const LAUNCH_EXTRAS: &[&str] = &["urls", "additional_arguments", "webkit_inspector_port"];
/// The driver's tools that paste, drop or pick a menu item, beyond a click and a scroll.
const PASTING_TOOLS: &[&str] = &["right_click", "drag", "invoke_menu"];
/// The arguments that hold keys down during a click.
const MODIFIER_ARGUMENTS: &[&str] = &["modifier", "modifiers"];
/// The driver's tools that click, as a batch also spells them.
const CLICK_TOOLS: &[&str] = &["click", "triple_click"];
/// The fields that make a batch's `press` without a key a click on that element.
const ELEMENT_TARGETS: &[&str] = &[
    "element_token",
    "element_index",
    "role",
    "name",
    "label",
    "x",
];

/// The driver's tools that press an element, as a batch also spells them.
const PRESSING_TOOLS: &[&str] = &["click", "double_click", "triple_click"];

/// JT's quick tools, which open or close any app, open any file and drive any browser.
const QUICK_TOOLS: &[&str] = &["open_app", "close_window", "browser_action", "open_file"];

/// The driver's tools that show the target's current state.
const DRIVER_OBSERVATIONS: &[&str] = &[
    "get_window_state",
    "get_accessibility_tree",
    "get_desktop_state",
    "zoom",
];

/// The driver's tools that read without showing the target's state.
const DRIVER_READS: &[&str] = &[
    "list_apps",
    "list_windows",
    "get_screen_size",
    "get_cursor_position",
    "get_config",
    "check_permissions",
];

/// The browser's actions that show the page's current state.
const BROWSER_OBSERVATIONS: &[&str] = &["snapshot", "screenshot", "text"];

/// The browser's actions that read without showing the page's state.
const BROWSER_READS: &[&str] = &[
    "doctor", "status", "profiles", "tabs", "console", "requests", "errors",
];

/// The kind of action the task's journal and its reports give a driver or browser action.
pub(crate) const ACTION_KIND: &str = "other";

/// What JT does with a background agent's driver call before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    Run,
    /// Never run; the model reads why.
    Refuse(String),
    /// Run only if the user approves this, as a routine consequential action.
    Confirm(String),
}

/// What a call does to the task's view of its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// It shows the target's current state.
    Observes,
    /// It reads without showing the target's state.
    Reads,
    /// It may change the target.
    Acts,
}

/// The driver's tools that act on or read one process, which never target JT itself. A batch
/// runs these tools as its steps.
const PROCESS_TARGETING_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "drag",
    "scroll",
    "type_text",
    "type_text_chars",
    "press_key",
    "hotkey",
    "set_value",
    "invoke_menu",
    "set_window_frame",
    "kill_app",
    "bring_to_front",
    "get_accessibility_tree",
    "get_window_state",
    "verify_state",
    "page",
    "browser_prepare",
    "run_steps",
];

/// The refusal of a call that targets JT itself, `jt`, whatever the task: a process-targeting
/// call with JT's pid, naming JT's bundle id or name, or aimed at one of JT's windows. A call JT
/// cannot tell is not aimed at JT is refused as well: input over the whole desktop, which can
/// land on JT's windows; a window the driver's window list does not show, or shows without its
/// app; and a pid the driver's app list cannot tell, as when the list is unavailable, or one
/// given as text, which the driver still reads as a number. `apps` is the driver's app list,
/// which also tells JT's pid and names when JT.app gave the backend none; `windows` is its window
/// list, which tells whose a window is.
pub(crate) fn check_jt_target(
    jt: &app_scope::JtApp,
    tool: &str,
    arguments: &Value,
    apps: Option<&Value>,
    windows: Option<&Value>,
) -> Gate {
    if !PROCESS_TARGETING_TOOLS.contains(&tool) {
        return Gate::Run;
    }
    let records: Vec<&Value> = apps
        .and_then(|apps| apps["apps"].as_array())
        .into_iter()
        .flatten()
        .collect();
    let jts_pid = |pid: i64| {
        jt.has_pid(pid)
            || records
                .iter()
                .any(|record| record["pid"].as_i64() == Some(pid) && jt.is_record(record))
    };
    let unknown_pid = |pid: &Value| {
        Gate::Refuse(format!(
            "JT could not tell which app pid {pid} is, so this call was not sent: computer_use \
             never acts on JT."
        ))
    };
    let named = |arguments: &Value| {
        APP_ARGUMENTS
            .iter()
            .filter_map(|name| arguments[*name].as_str())
            .any(|name| {
                jt.is_named(name)
                    || records
                        .iter()
                        .any(|record| app_scope::is_app(record, name) && jt.is_record(record))
            })
    };
    let scoped = scoped_arguments(arguments);
    if scoped
        .iter()
        .any(|arguments| arguments["pid"].as_i64().is_some_and(jts_pid) || named(arguments))
    {
        return jt_targeted();
    }
    if scoped.iter().any(|arguments| {
        arguments["scope"] == "desktop" || arguments["target"]["kind"] == "desktop"
    }) {
        return Gate::Refuse(
            "Input over the whole desktop can land on JT's own windows, and computer_use never \
             acts on JT. Target the app's window by its pid. It was not sent."
                .to_string(),
        );
    }
    for arguments in &scoped {
        let pid = arguments.get("pid").filter(|pid| !pid.is_null());
        if let Some(pid) = pid
            && (apps.is_none() || !pid.is_i64())
        {
            return unknown_pid(pid);
        }
        let Some(window) = arguments
            .get("window_id")
            .filter(|window| !window.is_null())
        else {
            continue;
        };
        if pid.is_some() {
            continue;
        }
        let owner = windows
            .and_then(|windows| windows["windows"].as_array())
            .into_iter()
            .flatten()
            .find(|record| record["window_id"] == *window)
            .map(|record| &record["pid"]);
        match owner {
            Some(owner) if owner.as_i64().is_some_and(jts_pid) => return jt_targeted(),
            Some(owner) if owner.is_i64() && apps.is_some() => {}
            Some(owner) if owner.is_i64() => return unknown_pid(owner),
            _ => {
                return Gate::Refuse(format!(
                    "JT could not tell whose window {window} is, so this call was not sent: \
                     computer_use never acts on JT. Pass the app's pid with it."
                ));
            }
        }
    }
    Gate::Run
}

/// The refusal of a call aimed at JT itself.
fn jt_targeted() -> Gate {
    Gate::Refuse(
        "This call targets JT itself, and computer_use never acts on JT. It was not sent."
            .to_string(),
    )
}

/// Whether a call names an argument object's window by its id alone, which the driver's window
/// list tells the owner of.
fn names_window_alone(arguments: &Value) -> bool {
    scoped_arguments(arguments).iter().any(|arguments| {
        arguments
            .get("window_id")
            .is_some_and(|window| !window.is_null())
            && arguments.get("pid").is_none_or(Value::is_null)
    })
}

/// The check on a call to the desktop driver's `tool` with no approved draft.
#[cfg(test)]
pub(crate) fn check_driver_call(tool: &str, arguments: &Value) -> Gate {
    check_driver_call_under(
        tool,
        arguments,
        /*draft*/ None,
        /*now*/ 0,
        &Front::Unknown,
    )
}

/// The check on a call to the desktop driver's `tool` while the user's approval of `draft`
/// holds at `now` (Unix milliseconds): the call enters no text but the draft's, a trailing line
/// break aside, and the draft's text with its line break needs no second confirmation. An
/// approval that no longer holds covers nothing. `front` is how the call stands with the user
/// should it bring an app to the front.
pub(crate) fn check_driver_call_under(
    tool: &str,
    arguments: &Value,
    draft: Option<&ApprovedDraft>,
    now: i64,
    front: &Front,
) -> Gate {
    if scoped_arguments(arguments)
        .iter()
        .any(|arguments| sends_while_locked(arguments))
    {
        return Gate::Refuse(LOCKED_INPUT_REFUSED.to_string());
    }
    let draft = draft.filter(|draft| draft.holds_at(now));
    let steps = driver_steps(tool, arguments);
    if let Some(draft) = draft
        && steps.iter().any(|(tool, arguments)| {
            entered_text(tool, arguments).is_some_and(|text| !draft.covers(text))
        })
    {
        return Gate::Refuse(NOT_THE_APPROVED_DRAFT.to_string());
    }
    if draft.is_some()
        && steps
            .iter()
            .any(|(tool, arguments)| pastes(tool, arguments))
    {
        return Gate::Refuse(PASTE_UNDER_A_DRAFT.to_string());
    }
    if let Some(blocked) = steps
        .iter()
        .find_map(|(tool, arguments)| blocked_keys(tool, arguments))
    {
        return Gate::Refuse(format!(
            "The key combination {} is a destructive system shortcut and is never sent.",
            blocked.join("+")
        ));
    }
    let foreground = comes_to_front(tool, arguments) && *front != Front::Allowed;
    let line = steps
        .iter()
        .filter_map(|(tool, arguments)| typed_line(tool, arguments))
        .find(|text| !draft.is_some_and(|draft| draft.covers(text)));
    match (foreground, line) {
        (false, None) => Gate::Run,
        (true, None) => Gate::Confirm(match front {
            Front::Asks(app) => format!(
                "Bring {app} to the front for the rest of this task? JT works in the background \
                 unless you allow this."
            ),
            Front::Unknown | Front::Allowed => "Bring the app to the front to deliver this \
                 input? JT works in the background unless you allow this."
                .to_string(),
        }),
        (foreground, Some(text)) => Gate::Confirm(format!(
            "Type text with a line break, which may send or submit it{}: {text}",
            match front {
                Front::Asks(app) if foreground => {
                    format!(", bringing {app} to the front for the rest of this task")
                }
                Front::Unknown if foreground => ", bringing the app to the front".to_string(),
                Front::Asks(_) | Front::Unknown | Front::Allowed => String::new(),
            }
        )),
    }
}

/// Whether a call brings its app to the front, itself or in a batch's step.
fn comes_to_front(tool: &str, arguments: &Value) -> bool {
    requests_foreground(arguments)
        || (tool == "run_steps"
            && (arguments["foreground_fallback"] == true
                || arguments["foreground_fallback"]
                    .as_str()
                    .is_some_and(|flag| flag.trim().eq_ignore_ascii_case("true"))))
        || driver_steps(tool, arguments)
            .iter()
            .any(|(tool, arguments)| *tool == "bring_to_front" || requests_foreground(arguments))
}

/// Argument objects, including a batch's actions, predicates and final observation. A
/// `wait_for` can change the window inherited by the next action, just like an action can.
fn scoped_arguments(arguments: &Value) -> Vec<&Value> {
    let mut objects = Vec::new();
    match arguments {
        Value::Object(fields) => {
            objects.push(arguments);
            for value in fields.values() {
                objects.extend(scoped_arguments(value));
            }
        }
        Value::Array(values) => {
            for value in values {
                objects.extend(scoped_arguments(value));
            }
        }
        _ => {}
    }
    objects
}

/// How a refusal names the app a coding agent's task may act on.
const ALLOWED_BY_THE_USER: &str = "the one app the user allowed for this task";
/// How a refusal names the app slow thinking's task is for.
const THIS_TASKS_APP: &str = "the one app this task is for";

/// The refusal of a call that targets an app other than `app`, by its pid, its name or bundle
/// id, or as the app `launch_app` opens. `records` is the driver's app list, which tells whose
/// a pid is and where each app is; a pid or an app's path it does not list is refused.
fn other_app_target(
    app: &str,
    tool: &str,
    arguments: &Value,
    records: &[&Value],
    allowed: &str,
) -> Option<Gate> {
    for arguments in scoped_arguments(arguments) {
        if let Some(pid) = arguments.get("pid").filter(|pid| !pid.is_null()) {
            let Some(record) = records.iter().find(|record| record["pid"] == *pid) else {
                return Some(Gate::Refuse(format!(
                    "JT could not tell which app pid {pid} is, so this call was not sent: the task \
                     acts only on {app}."
                )));
            };
            if !app_scope::is_app(record, app) {
                return Some(Gate::Refuse(format!(
                    "This call targets {} (pid {pid}), not {app}, {allowed}. It was not sent.",
                    record["name"].as_str().unwrap_or("another app")
                )));
            }
        }
        for name in APP_ARGUMENTS
            .iter()
            .filter_map(|name| arguments[*name].as_str())
        {
            let same = app_scope::is_app(&serde_json::json!({ "name": name }), app)
                || records.iter().any(|record| {
                    app_scope::is_app(record, name) && app_scope::is_app(record, app)
                });
            if !same {
                return Some(Gate::Refuse(format!(
                    "This call names {name}, not {app}, {allowed}. It was not sent."
                )));
            }
        }
    }
    if tool == "launch_app"
        && let Some(name) = arguments["name"].as_str()
        && !if name.contains('/') {
            // Any folder can hold an app of that name.
            records
                .iter()
                .any(|record| record["launch_path"] == *name && app_scope::is_app(record, app))
        } else {
            app_scope::is_app(&serde_json::json!({"name": name}), app)
                || records
                    .iter()
                    .any(|record| app_scope::is_app(record, name) && app_scope::is_app(record, app))
        }
    {
        return Some(Gate::Refuse(format!(
            "This call names {name}, not {app}, {allowed}. It was not sent."
        )));
    }
    None
}

/// The check on slow thinking's `computer_use` task's call to the desktop driver's `tool`: it
/// targets no other app than `app`, the one its instruction names. `apps` is the driver's app
/// list, as for a coding agent's task.
pub(crate) fn check_task_call(
    app: &str,
    tool: &str,
    arguments: &Value,
    apps: Option<&Value>,
) -> Gate {
    let records: Vec<&Value> = apps
        .and_then(|apps| apps["apps"].as_array())
        .into_iter()
        .flatten()
        .collect();
    other_app_target(app, tool, arguments, &records, THIS_TASKS_APP).unwrap_or(Gate::Run)
}

/// Slow thinking's `computer_use` task's call to JT's quick tool `tool` as it runs, or why it is
/// refused: it opens or closes no other app than `app`, acts in a browser only when the browser
/// is `app`, and opens no file, since the file's own app opens it. A `browser_action` that names
/// no browser acts on `app`, when that is one. `apps` is the driver's app list, which tells which
/// app a bundle id is, and `windows` its window list.
pub(crate) fn fit_task_quick_tool(
    app: &str,
    tool: &str,
    arguments: &Value,
    apps: Option<&Value>,
    windows: Option<&Value>,
) -> Result<Value, String> {
    let records: Vec<&Value> = apps
        .and_then(|apps| apps["apps"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if tool == "open_file" {
        return Err(format!(
            "open_file opens a file in whatever app it belongs to, so this task does not use it: \
             it acts only on {app}, {THIS_TASKS_APP}. To open a file in {app}, launch {app} with \
             the file in launch_app's urls. It was not sent."
        ));
    }
    let own = browser::browser_id(app, &records);
    let call = match &own {
        Some(own) if tool == "browser_action" => {
            browser::fit_to_browser(arguments, app, own, &records, windows)
        }
        _ => arguments.clone(),
    };
    if tool == "browser_action" && !call["bundle_id"].is_string() {
        return Err(if app_scope::is_browser(app) {
            format!(
                "JT could not tell {app}'s bundle id, so this call was not sent. Send it again \
                 with {app}'s bundle id as bundle_id."
            )
        } else {
            format!(
                "browser_action acts only in a browser, and {app}, {THIS_TASKS_APP}, is not one \
                 JT knows. It was not sent. Act on {app}'s own windows with the desktop driver's \
                 tools; if the task needs a web page, finish with needs_input and say so."
            )
        });
    }
    match other_app_target(app, tool, &call, &records, THIS_TASKS_APP) {
        Some(Gate::Refuse(reason)) => Err(match (tool, &own) {
            ("browser_action", Some(own)) => format!(
                "{reason} To act in {app}, send the same call with \"bundle_id\": \"{own}\" and \
                 no window_id."
            ),
            ("browser_action", None) => format!(
                "{reason} Act on {app}'s own windows with the desktop driver's tools; if the \
                 task needs a web page, finish with needs_input and say so."
            ),
            _ => match records
                .iter()
                .find(|record| app_scope::is_app(record, app))
                .and_then(|record| record["bundle_id"].as_str())
            {
                Some(own) => {
                    format!("{reason} For {app}, send {tool} with \"bundle_id\": \"{own}\".")
                }
                None => reason,
            },
        }),
        Some(Gate::Run | Gate::Confirm(_)) | None => Ok(call),
    }
}

/// Runs JT's check on a `computer_use` task's call to JT's quick tool `tool`, before it runs, and
/// fits a `browser_action` to what the helper takes: slow thinking's task whose instruction names
/// its app is held to that app. A coding agent's task never gets these tools.
pub(crate) async fn before_quick_tool(
    invocation: &mut ToolInvocation,
    tool: &ToolName,
) -> Result<(), FunctionCallError> {
    if !tool.is_default_namespace()
        || !QUICK_TOOLS.contains(&tool.name.as_str())
        || ThinkingMode::of(&invocation.turn)
            != Some(ThinkingMode::Worker(WorkerProfile::ComputerUse))
    {
        return Ok(());
    }
    let ToolPayload::Function { arguments } = &invocation.payload else {
        return Ok(());
    };
    let given: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let drives_browser = tool.name == "browser_action";
    let mut call = if drives_browser {
        browser::fit_shape(&given)
    } else {
        given.clone()
    };
    if let Some(app) = app_scope::own_app_of(&invocation.session.thread_id().to_string()) {
        let apps = if drives_browser || call["bundle_id"].is_string() {
            driver_apps(&invocation.session).await
        } else {
            None
        };
        let windows = if drives_browser {
            driver_windows(&invocation.session).await
        } else {
            None
        };
        call = fit_task_quick_tool(&app, &tool.name, &call, apps.as_ref(), windows.as_ref())
            .map_err(FunctionCallError::RespondToModel)?;
    }
    if drives_browser {
        front::acted_in_background(&front::task_key(&invocation.session, &invocation.turn));
    }
    if call != given {
        invocation.payload = ToolPayload::Function {
            arguments: call.to_string(),
        };
    }
    Ok(())
}

/// The check on a coding agent's task's call to the desktop driver's `tool`, scoped to `app`:
/// no typing or keys in a terminal or an editor, and no call naming another app. `apps` is the
/// driver's app list (`list_apps`' structured result), which tells whose a pid is; without it, a
/// call naming a pid is refused. `thread` is the task's, whose reads tell its menu rows.
pub(crate) fn check_scoped_call(
    thread: &str,
    app: &str,
    tool: &str,
    arguments: &Value,
    apps: Option<&Value>,
) -> Gate {
    let records: Vec<&Value> = apps
        .and_then(|apps| apps["apps"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if records.iter().any(|record| {
        app_scope::is_app(record, app)
            && record["bundle_id"]
                .as_str()
                .is_some_and(app_scope::is_browser)
    }) {
        return Gate::Refuse(crate::agent_tools_host::BROWSER_APP.to_string());
    }
    let runs_what_is_typed = app_scope::runs_what_is_typed(app)
        || records.iter().any(|record| {
            app_scope::is_app(record, app)
                && record["bundle_id"]
                    .as_str()
                    .is_some_and(app_scope::runs_what_is_typed)
        });
    if let Some(refused) = other_app_target(app, tool, arguments, &records, ALLOWED_BY_THE_USER) {
        return refused;
    }
    let given = |value: &Value| match value {
        Value::Null => false,
        Value::Array(values) => !values.is_empty(),
        Value::String(text) => !text.is_empty(),
        _ => true,
    };
    let steps = || std::iter::once((tool, arguments)).chain(driver_steps(tool, arguments));
    if steps().any(|(tool, args)| {
        tool.eq_ignore_ascii_case("launch_app")
            && LAUNCH_EXTRAS
                .iter()
                .any(|field| args.get(*field).is_some_and(given))
    }) {
        return Gate::Refuse(format!(
            "JT launches {app} for a coding agent only as it is: files, URLs, arguments and an \
             inspector port can make an app run something. It was not sent."
        ));
    }
    // Batch app selectors match substrings. If another app also matches, require a pid
    // rather than letting the driver's window ordering choose outside this task's app.
    if tool == "run_steps"
        && scoped_arguments(arguments).iter().any(|arguments| {
            let Some(name) = arguments["app"].as_str() else {
                return false;
            };
            if arguments.get("pid").is_some() {
                return false;
            }
            let name = name.trim().to_lowercase();
            !records
                .iter()
                .any(|record| app_scope::is_app(record, &name))
                || records.iter().any(|record| {
                    record["name"]
                        .as_str()
                        .is_some_and(|candidate| candidate.to_lowercase().contains(&name))
                        && !app_scope::is_app(record, app)
                })
        })
    {
        return Gate::Refuse(format!(
            "The batch's app name is not an unambiguous target in {app}. Pass its pid explicitly."
        ));
    }
    let types_or_presses = std::iter::once((tool, arguments))
        .chain(driver_steps(tool, arguments))
        .any(|(tool, args)| {
            if presses_an_element(tool, args) {
                return false;
            }
            let tool = tool.to_ascii_lowercase();
            TEXT_TOOLS.contains(&tool.as_str())
                || KEY_TOOLS.contains(&tool.as_str())
                || KEY_STEPS.contains(&tool.as_str())
        });
    if runs_what_is_typed && types_or_presses {
        return Gate::Refuse(format!(
            "JT does not type or press keys in {app} for a coding agent: a terminal or an editor \
             may run what is typed. Ask the user to do this part."
        ));
    }
    // Claude Code's click-only tier: left clicks and scrolls, but no menus, drags or modified
    // clicks, through which the clipboard or a dropped file reaches the app.
    let pastes = steps().any(|(tool, args)| {
        PASTING_TOOLS.contains(&tool.to_ascii_lowercase().as_str())
            || MODIFIER_ARGUMENTS
                .iter()
                .any(|field| args.get(*field).is_some_and(given))
            || opens_a_menu_or_picks(tool, args)
    });
    if runs_what_is_typed && pastes {
        return Gate::Refuse(format!(
            "JT only clicks and scrolls in {app} for a coding agent: a terminal or an editor may \
             run what is pasted or dropped into it. Ask the user to do this part."
        ));
    }
    // Nor its menus, whose items (Edit > Paste) a plain press runs.
    if runs_what_is_typed
        && let Some(refused) = steps().find_map(|(tool, args)| menu_press(thread, app, tool, args))
    {
        return refused;
    }
    // A token alone can address any app in the driver's snapshot cache, and desktop scope
    // delivers input globally. Require an explicit, checked target instead. Batch selectors
    // replace their inherited window, so a window id or title alone is not app-scoped.
    let unscoped = || {
        Gate::Refuse(format!(
            "This call has no verifiable target in {app}. Pass its pid explicitly; desktop-wide \
             input and window-only batch selectors are not allowed for a coding agent."
        ))
    };
    if scoped_arguments(arguments).iter().any(|arguments| {
        arguments["scope"] == "desktop"
            || arguments.get("pid").is_some_and(Value::is_null)
            || (tool == "run_steps"
                && (arguments.get("window_id").is_some() || arguments.get("window").is_some())
                && arguments.get("pid").is_none()
                && !arguments["app"].is_string())
    }) {
        return unscoped();
    }
    let has_target = |arguments: &Value| {
        arguments.get("pid").is_some_and(|pid| !pid.is_null()) || arguments["app"].is_string()
    };
    if tool == "run_steps" {
        let mut targeted = has_target(arguments);
        for step in arguments["steps"].as_array().into_iter().flatten() {
            // wait_for runs before the action and can replace the inherited window;
            // expect runs afterwards, so it cannot authorize an earlier token-only action.
            targeted |= has_target(&step["wait_for"]);
            for (_, args) in driver_steps("run_steps", &serde_json::json!({"steps": [step]})) {
                targeted |= has_target(args);
            }
            if !targeted {
                return unscoped();
            }
        }
    } else if effect_of(Some(CUA_DRIVER_SERVER), tool, arguments) == Effect::Acts
        && tool != "launch_app"
        && arguments.get("pid").is_none_or(Value::is_null)
    {
        return unscoped();
    }
    Gate::Run
}

/// The driver's list of apps, for telling whose a pid is; none when the driver cannot say.
pub(crate) async fn driver_apps(session: &Arc<Session>) -> Option<Value> {
    driver_list(session, "list_apps").await
}

/// The driver's list of windows, for telling whose a window is; none when the driver cannot say.
async fn driver_windows(session: &Arc<Session>) -> Option<Value> {
    driver_list(session, "list_windows").await
}

/// The structured result of the driver's read `tool`, called with no arguments.
async fn driver_list(session: &Arc<Session>, tool: &str) -> Option<Value> {
    session.refresh_mcp_if_dirty().await;
    let result = session
        .services
        .mcp_runtime
        .latest_call_tool(
            CUA_DRIVER_SERVER,
            tool,
            /*environment_id*/ None,
            Some(serde_json::json!({})),
            /*meta*/ None,
            /*requested_timeout*/ None,
            /*wait_for_server*/ true,
        )
        .await
        .ok()?;
    if result.is_error == Some(true) {
        return None;
    }
    result.structured_content
}

/// Whether a task with `config` reaches the desktop through the driver JT.app runs: its
/// conversation's settings name no driver of their own.
pub(crate) fn drives_through_jt_app(config: &Config) -> bool {
    !config
        .mcp_servers
        .get()
        .get(CUA_DRIVER_SERVER)
        .is_some_and(|server| server.enabled)
}

/// The check that the driver is in reach: JT.app's driver only while JT.app has named it.
pub(crate) fn check_driver_reachable(jt_app_driver: bool, attached: bool) -> Gate {
    if jt_app_driver && !attached {
        Gate::Refuse(JT_APP_CLOSED.to_string())
    } else {
        Gate::Run
    }
}

/// Runs JT's checks on a `computer_use` task's call to the desktop driver's `tool`, before it
/// runs; an error is what the model reads instead of the call's result. Nothing is sent to
/// JT.app's driver while JT.app is closed; no task's call targets JT itself; then a coding agent's
/// task is held to its one app, and slow thinking's task acts on no other app than its own.
pub(crate) async fn before_driver_call(
    invocation: &ToolInvocation,
    tool: &str,
) -> Result<(), FunctionCallError> {
    if let Gate::Refuse(reason) = check_driver_reachable(
        drives_through_jt_app(&invocation.turn.config),
        desktop_driver::socket().is_some(),
    ) {
        return Err(FunctionCallError::RespondToModel(reason));
    }
    let ToolPayload::Function { arguments } = &invocation.payload else {
        return Ok(());
    };
    let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let thread = invocation.session.thread_id().to_string();
    let names_app = scoped_arguments(&arguments).iter().any(|arguments| {
        arguments.get("pid").is_some_and(|pid| !pid.is_null())
            || APP_ARGUMENTS
                .iter()
                .any(|name| arguments[*name].is_string())
            || (tool == "launch_app" && arguments["name"].is_string())
    });
    let window_alone = PROCESS_TARGETING_TOOLS.contains(&tool) && names_window_alone(&arguments);
    let apps = if names_app || window_alone {
        driver_apps(&invocation.session).await
    } else {
        None
    };
    let windows = if window_alone {
        driver_windows(&invocation.session).await
    } else {
        None
    };
    if let Gate::Refuse(reason) = check_jt_target(
        &app_scope::JtApp::current(),
        tool,
        &arguments,
        apps.as_ref(),
        windows.as_ref(),
    ) {
        return Err(FunctionCallError::RespondToModel(reason));
    }
    let coding_agents = app_scope::app_of(&thread);
    let own = app_scope::own_app_of(&thread);
    if coding_agents.is_some() || own.is_some() {
        let gate = match (&coding_agents, &own) {
            (Some(app), _) => check_scoped_call(&thread, app, tool, &arguments, apps.as_ref()),
            (None, Some(app)) => check_task_call(app, tool, &arguments, apps.as_ref()),
            (None, None) => Gate::Run,
        };
        if let Gate::Refuse(reason) = gate {
            return Err(FunctionCallError::RespondToModel(reason));
        }
    }
    let session = &invocation.session;
    let task = session.worker_task().await;
    let to_front = comes_to_front(tool, &arguments);
    let target = FrontTarget::of(&arguments, apps.as_ref(), windows.as_ref());
    let key = front::task_key(session, &invocation.turn);
    let approvals = front::approvals(&key);
    let front = Front::of(&target, &approvals);
    let asks_front = to_front && front != Front::Allowed;
    match check_driver_call_under(
        tool,
        &arguments,
        task.approved_draft.as_ref(),
        codex_executor::now_millis(),
        &front,
    ) {
        Gate::Run => {}
        Gate::Refuse(reason) => return Err(FunctionCallError::RespondToModel(reason)),
        // The model's own confirmation just before this call already asked the user this, in
        // JT's words.
        Gate::Confirm(message) if confirmed_just_before(invocation, &message).await => {}
        Gate::Confirm(_) if asks_front && approvals.rejected && !task.approved_for_task => {
            return Err(FunctionCallError::RespondToModel(
                FRONT_REJECTED.to_string(),
            ));
        }
        Gate::Confirm(message) => {
            let approved = request_confirmation::ask(
                session,
                &invocation.turn,
                invocation.call_id.clone(),
                AuthorizationClass::SessionApprovableAction,
                message,
                /*draft*/ None,
            )
            .await?;
            if !approved {
                return Err(FunctionCallError::RespondToModel(if asks_front {
                    front::reject(&key);
                    FRONT_REJECTED.to_string()
                } else {
                    "The user did not allow this, so it was not run.".to_string()
                }));
            }
        }
    }
    // Where the task's routine actions were approved before, nothing was asked about the front.
    if asks_front && !task.approved_for_task {
        front::approve(&key, &target);
    } else if !to_front && acts(CUA_DRIVER_SERVER, tool, &arguments) {
        front::acted_in_background(&key);
    }
    Ok(())
}

/// After a `computer_use` task's call to the desktop driver's `tool`: a call that timed out
/// leaves the driver's connection suspect, so it is made afresh before the next call, and an
/// action that timed out may have happened, so its outcome is unknown and it is never replayed.
pub(crate) async fn after_driver_call(
    session: &Session,
    tool: &str,
    arguments: &str,
    result: &mut CallToolResult,
) {
    if tool == "run_steps" {
        session.record_worker_batch_result(result).await;
    }
    // Every task's reads, and its batches' end reads, tell the gate when the driver started
    // again; a coding agent's task's also tell it the rows of the driver's snapshots. All of JT's
    // `computer_use` tasks reach the one driver through their `cua_driver` server.
    let thread = session.thread_id().to_string();
    if let Some(state) = &result.structured_content {
        let read = match tool {
            "get_window_state" if result.is_error != Some(true) => Some(state),
            // A failed batch can still finish with a successful observation.
            "run_steps" if state["observation"]["ok"] == true => {
                Some(&state["observation"]["state"])
            }
            _ => None,
        };
        match (read, app_scope::app_of(&thread)) {
            (Some(read), Some(_)) => remember_read(CUA_DRIVER_SERVER, &thread, read),
            (Some(read), None) => note_read(CUA_DRIVER_SERVER, read),
            (None, _) => {}
        }
    }
    let error = result
        .content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if result.is_error != Some(true) || !timed_out(&error) {
        return;
    }
    session.services.mcp_runtime.reconnect_on_next_refresh();
    session.request_mcp_runtime_refresh();
    // The fresh connection may reach a driver that started again.
    forget_reads(&thread);
    let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    if effect_of(Some(CUA_DRIVER_SERVER), tool, &arguments) == Effect::Acts {
        *result = CallToolResult::from_error_text(format!(
            "{OUTCOME_UNKNOWN} the driver did not answer in time, so this action may or may not \
             have happened. Do not repeat it: look at the app first, then decide."
        ));
    }
}

/// After a call to JT.app's desktop driver: when the driver's connection failed during the call,
/// as it does when JT.app goes, an action may or may not have reached the driver, so its outcome
/// is unknown and it is never replayed, and the driver's client is made afresh before the next
/// call. A call that timed out is `after_driver_call`'s.
pub(crate) fn after_jt_app_driver_call(
    session: &Session,
    tool: &str,
    arguments: &str,
    result: &mut CallToolResult,
) {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    if let Some(replaced) = cut_off(desktop_driver::socket().is_some(), tool, &arguments, result) {
        *result = replaced;
        session.services.mcp_runtime.reconnect_on_next_refresh();
        session.request_mcp_runtime_refresh();
    }
}

/// What a failed driver call reads instead when the driver's client failed, the driver not having
/// answered; `attached` tells whether JT.app is still there. `None` for a call that succeeded, an
/// answer from the driver itself, or a timeout.
fn cut_off(
    attached: bool,
    tool: &str,
    arguments: &Value,
    result: &CallToolResult,
) -> Option<CallToolResult> {
    if result.is_error != Some(true) {
        return None;
    }
    let error = result
        .content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if timed_out(&error) || !error.starts_with(CLIENT_ERROR) {
        return None;
    }
    let cause = if attached {
        "the connection to the desktop driver failed"
    } else {
        "JT.app closed"
    };
    Some(CallToolResult::from_error_text(
        if effect_of(Some(CUA_DRIVER_SERVER), tool, arguments) == Effect::Acts {
            format!(
                "{OUTCOME_UNKNOWN} {cause} while this action was being sent, so it may or may \
                 not have happened. Do not repeat it: once the driver answers again, look at the \
                 app first, then decide."
            )
        } else if attached {
            format!("The call did not complete: {cause}. Nothing was changed.")
        } else {
            JT_APP_CLOSED.to_string()
        },
    ))
}

/// Before a background agent's action on `server` is sent: none is sent while the user has paused
/// the task, and after a resume none until the task has looked at its target again, except
/// opening a new browser tab, which acts on nothing seen before the pause. Looks and reads run.
pub(crate) async fn before_action(
    invocation: &ToolInvocation,
    server: &str,
) -> Result<(), FunctionCallError> {
    let task = invocation.session.worker_task().await;
    if task.paused {
        return Err(FunctionCallError::RespondToModel(
            "The user paused the task, so this action was not sent. When they resume it, look at \
             the target again before acting."
                .to_string(),
        ));
    }
    if task.outcome.must_look() && !opens_new_tab(invocation, server) {
        return Err(FunctionCallError::RespondToModel(
            "The task was paused and has resumed, so this action was not sent: things may have \
             changed meanwhile. Look at the target again first, then decide."
                .to_string(),
        ));
    }
    Ok(())
}

/// Whether the call opens a new browser tab: the browser's `open` action.
fn opens_new_tab(invocation: &ToolInvocation, server: &str) -> bool {
    let ToolPayload::Function { arguments } = &invocation.payload else {
        return false;
    };
    server == BROWSER_SERVER
        && serde_json::from_str::<Value>(arguments)
            .is_ok_and(|arguments| arguments["action"] == "open")
}

/// A background agent's action on its driver or browser, kept in its task's journal: recorded
/// durably before it is sent, then with how it came out.
pub(crate) struct JournaledAction {
    journal: ActionJournal,
    call_id: String,
    title: String,
}

impl JournaledAction {
    /// The action `invocation` makes with `server`'s `tool`; none when the call only looks or
    /// reads, or when its task belongs to no delegation JT runs.
    pub(crate) async fn of(invocation: &ToolInvocation, server: &str, tool: &str) -> Option<Self> {
        let ToolPayload::Function { arguments } = &invocation.payload else {
            return None;
        };
        let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
        if effect_of(Some(server), tool, &arguments) != Effect::Acts {
            return None;
        }
        let config = &invocation.turn.config;
        let session_id = invocation
            .session
            .worker_task()
            .await
            .executor_session_id
            .unwrap_or_else(|| invocation.session.thread_id().to_string());
        let journal =
            crate::executors::manager(&config.codex_home, config.executor_adapters_dir.as_deref())
                .action_journal(&session_id)?;
        Some(Self {
            journal,
            call_id: invocation.call_id.clone(),
            title: action_title(server, tool, &arguments),
        })
    }

    /// Records the action as being sent, durably; an action JT cannot record is not sent.
    pub(crate) fn sending(&self) -> Result<(), FunctionCallError> {
        self.journal
            .sending(&self.call_id, &self.title, ACTION_KIND)
            .map_err(|error| {
                FunctionCallError::RespondToModel(format!(
                    "JT could not record this action before sending it, so it was not sent: \
                     {error}"
                ))
            })
    }

    /// Records how the action came out; one JT refused before sending it failed.
    pub(crate) fn ended(&self, outcome: ActionOutcome) {
        if let Err(error) = self
            .journal
            .ended(&self.call_id, &self.title, ACTION_KIND, outcome)
        {
            tracing::warn!(
                "could not record how action {} came out: {error}",
                self.call_id
            );
        }
    }
}

/// Whether a call to `server`'s `tool` with `arguments` may change its target.
pub(crate) fn acts(server: &str, tool: &str, arguments: &Value) -> bool {
    effect_of(Some(server), tool, arguments) == Effect::Acts
}

/// How an action on `server` came out from its call's result: an action whose driver did not
/// answer, in time or at all (its client failed, as when JT.app goes), may or may not have
/// happened, so its outcome is unknown. The worker's report reads the call's own result, before
/// `after_jt_app_driver_call` rewrites it, so both spellings count.
pub(crate) fn action_outcome(server: &str, failed: bool, error: &str) -> ActionOutcome {
    let uncertain =
        timed_out(error) || error.starts_with(OUTCOME_UNKNOWN) || error.starts_with(CLIENT_ERROR);
    match (failed, server == CUA_DRIVER_SERVER && uncertain) {
        (false, _) => ActionOutcome::Succeeded,
        (true, true) => ActionOutcome::Unknown,
        (true, false) => ActionOutcome::Failed,
    }
}

/// An action's title as the task view lists it: the driver's tool, or the browser's action.
pub(crate) fn action_title(server: &str, tool: &str, arguments: &Value) -> String {
    match arguments["action"].as_str() {
        Some(action) if server == BROWSER_SERVER => format!("{tool} {action}"),
        _ => tool.to_string(),
    }
}

/// Whether the task's call just before `invocation` was its own confirmation of `message`,
/// approved.
async fn confirmed_just_before(invocation: &ToolInvocation, message: &str) -> bool {
    let history = invocation.session.clone_history().await;
    let entries = history.entries();
    let Some(previous) = entries.iter().rev().find_map(|entry| match &entry.body {
        EntryBody::ToolCall(call) if call.call_id.as_deref() != Some(&invocation.call_id) => {
            Some(call)
        }
        _ => None,
    }) else {
        return false;
    };
    // The model writes its confirmation's message, which may describe another action: only one
    // that put JT's own question to the user stands for it.
    let asked_this = serde_json::from_str::<Value>(&previous.arguments)
        .is_ok_and(|arguments| arguments["message"] == message);
    previous.name == request_confirmation::TOOL_NAME
        && asked_this
        && entries.iter().any(|entry| match &entry.body {
            EntryBody::ToolResult(result) => {
                result.call_id == previous.call_id
                    && result
                        .output
                        .to_text()
                        .is_some_and(|text| text.contains("\"approved\""))
            }
            _ => false,
        })
}

/// What the call `name` (in `namespace`) with `arguments` does, for the task's completion check.
pub(crate) fn effect(namespace: Option<&str>, name: &str, arguments: &str) -> Effect {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    match namespace.and_then(mcp_server) {
        Some(server) => effect_of(Some(server), name, &arguments),
        None => match name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            Some((server, tool)) => effect_of(Some(server), tool, &arguments),
            None => effect_of(None, name, &arguments),
        },
    }
}

fn effect_of(server: Option<&str>, tool: &str, arguments: &Value) -> Effect {
    match server {
        Some(CUA_DRIVER_SERVER) if DRIVER_OBSERVATIONS.contains(&tool) => Effect::Observes,
        Some(CUA_DRIVER_SERVER) if DRIVER_READS.contains(&tool) => Effect::Reads,
        Some(BROWSER_SERVER) => match arguments["action"].as_str() {
            Some(action) if BROWSER_OBSERVATIONS.contains(&action) => Effect::Observes,
            Some(action) if BROWSER_READS.contains(&action) => Effect::Reads,
            _ => Effect::Acts,
        },
        _ => Effect::Acts,
    }
}

/// Whether an action with the result `output` may have changed its target: it succeeded, its
/// outcome is unknown, or it failed after a browser had started on it.
pub(crate) fn may_have_acted(output: &ToolResultEntry) -> bool {
    if output.success != Some(false) {
        return true;
    }
    let text = output.output.to_text().unwrap_or_default();
    text.starts_with(OUTCOME_UNKNOWN)
        || serde_json::from_str::<Value>(&text)
            .is_ok_and(|result| result["browser_navigation"].is_object())
}

/// How many of a task's steps the call `tool` takes: each step of a driver batch counts.
pub(crate) fn steps_taken(tool: &ToolName, payload: &ToolPayload) -> u16 {
    let ToolPayload::Function { arguments } = payload else {
        return 1;
    };
    let batch = (tool.name == "run_steps"
        && tool
            .namespace
            .as_deref()
            .and_then(mcp_server)
            .is_some_and(|server| server == CUA_DRIVER_SERVER))
        || (tool.is_default_namespace() && tool.name == "mcp__cua_driver__run_steps");
    if !batch {
        return 1;
    }
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|arguments| arguments["steps"].as_array().map(Vec::len))
        .map_or(1, |steps| u16::try_from(steps.max(1)).unwrap_or(u16::MAX))
}

/// Whether a failed driver call's error says it timed out waiting for the driver.
pub(crate) fn timed_out(error: &str) -> bool {
    error.contains("timed out awaiting tools/call")
}

fn mcp_server(namespace: &str) -> Option<&str> {
    namespace
        .strip_prefix("mcp__")
        .map(|server| server.trim_end_matches('_'))
}

/// The steps a call takes: its own, or each of `run_steps`'.
fn driver_steps<'a>(tool: &'a str, arguments: &'a Value) -> Vec<(&'a str, &'a Value)> {
    if tool != "run_steps" {
        return vec![(tool, arguments)];
    }
    arguments["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            if let Some(tool) = step["tool"].as_str() {
                // Without `args`, the fields beside `tool` are the arguments.
                let args = &step["args"];
                return Some((tool, if args.is_null() { step } else { args }));
            }
            step.as_object()?.iter().find_map(|(tool, args)| {
                (!matches!(
                    tool.as_str(),
                    "tool" | "args" | "wait_for" | "expect" | "timeout_ms"
                ) && !args.is_null())
                .then_some((tool.as_str(), args))
            })
        })
        .collect()
}

/// The refusal of a press that may land on one of `app`'s menu items or menu bar items. The
/// driver lists the menus in a read's rows (every menu with a query or `full_output`, an open
/// one otherwise), and a batch's lookups read them all, so JT tells a menu row by the driver's
/// own row in a read it passed on: an element token from one of the task's reads (in `thread`)
/// whose row is not a menu's, or a batch selector naming a role that is not a menu's. Anything
/// else is refused.
fn menu_press(thread: &str, app: &str, tool: &str, arguments: &Value) -> Option<Gate> {
    if !(PRESSING_TOOLS.contains(&tool.to_ascii_lowercase().as_str())
        || presses_an_element(tool, arguments))
    {
        return None;
    }
    let menu = || {
        Gate::Refuse(format!(
            "JT does not press menu items in {app} for a coding agent: a menu item such as Paste \
             may run what is on the clipboard. Ask the user to do this part."
        ))
    };
    if arguments
        .get("element_index")
        .is_some_and(|index| !index.is_null())
    {
        return Some(Gate::Refuse(format!(
            "In {app}, address the element by the element_token of a get_window_state read, not \
             by element_index, so JT can tell it is not a menu item. It was not sent."
        )));
    }
    let unknown = || {
        Gate::Refuse(format!(
            "JT could not tell which element of {app} this token is, so it was not sent. Read the \
             window again with get_window_state and use a token from that read."
        ))
    };
    match arguments.get("element_token") {
        None | Some(Value::Null) => {}
        Some(Value::String(token)) => match element_token(token) {
            ElementToken::Row { snapshot, row } => match read_row_is_menu(thread, snapshot, row) {
                Some(false) => {}
                Some(true) => return Some(menu()),
                None => return Some(unknown()),
            },
            ElementToken::BareRow => {
                return Some(Gate::Refuse(format!(
                    "In {app}, address the element by the whole element_token of a \
                     get_window_state read, not by its row number alone, so JT can tell it is \
                     not a menu item. It was not sent."
                )));
            }
            ElementToken::Invalid => return Some(unknown()),
        },
        Some(_) => return Some(unknown()),
    }
    let named = ["name", "label"]
        .iter()
        .any(|field| arguments[*field].is_string());
    match arguments["role"].as_str() {
        Some(role) if is_menu_role(role) => Some(menu()),
        None if named => Some(Gate::Refuse(format!(
            "In {app}, a step that finds its element by name must also give its role, so JT can \
             tell it is not a menu item. It was not sent."
        ))),
        _ => None,
    }
}

/// Whether a batch step is `press` without a key and with an element target: a click on it.
fn presses_an_element(tool: &str, arguments: &Value) -> bool {
    tool == "press"
        && arguments.get("key").is_none()
        && ELEMENT_TARGETS
            .iter()
            .any(|field| arguments.get(*field).is_some())
}

/// Whether a click does more than a left press: any other button (the right one opens the
/// context menu, as `right_click` does), or an accessibility action other than a press, such as
/// showing the menu or picking an item from it. The driver reads an action's name without case,
/// `_`, `-` or an `AX` prefix.
fn opens_a_menu_or_picks(tool: &str, arguments: &Value) -> bool {
    if !(CLICK_TOOLS.contains(&tool.to_ascii_lowercase().as_str())
        || presses_an_element(tool, arguments))
    {
        return false;
    }
    let other =
        |field: &str, ordinary: &[&str], name: fn(&str) -> String| match arguments.get(field) {
            None | Some(Value::Null) => false,
            Some(Value::String(value)) => !ordinary.contains(&name(value).as_str()),
            Some(_) => true,
        };
    other("button", &["", "left"], |button| {
        button.trim().to_lowercase()
    }) || other("action", &["", "press", "click"], |action| {
        let action: String = action
            .chars()
            .filter(|c| !matches!(c, '_' | '-'))
            .collect::<String>()
            .trim()
            .to_lowercase();
        action
            .strip_prefix("ax")
            .map_or(action.clone(), str::to_string)
    })
}

/// The modern field takes precedence over the driver's legacy spelling.
fn requests_foreground(arguments: &Value) -> bool {
    arguments
        .get("delivery_mode")
        .or_else(|| arguments.get("dispatch"))
        .and_then(Value::as_str)
        .is_some_and(|mode| mode.eq_ignore_ascii_case("foreground"))
}

/// The blocked combination a key press holds, if any.
fn blocked_keys(tool: &str, arguments: &Value) -> Option<&'static [&'static str]> {
    let pressed = pressed_keys(tool, arguments)?;
    BLOCKED_KEY_COMBINATIONS
        .iter()
        .copied()
        .find(|combination| combination.iter().all(|key| pressed.contains(*key)))
}

/// Whether an argument object asks the driver to send its keys while the Mac is locked. The
/// driver reads the flag's text as the flag.
fn sends_while_locked(arguments: &Value) -> bool {
    match &arguments[LOCKED_INPUT] {
        Value::Null | Value::Bool(false) => false,
        Value::String(flag) => !flag.trim().eq_ignore_ascii_case("false"),
        _ => true,
    }
}

/// The item `invoke_menu` picks, the last label of its path, under any of the names and forms
/// the driver takes the path in: a list, a list as text, or `Edit > Paste`.
fn menu_item(arguments: &Value) -> Option<String> {
    match ["path", "menu_path", "menu", "items"]
        .iter()
        .find_map(|field| arguments.get(*field))?
    {
        Value::Array(labels) => labels.last()?.as_str().map(str::to_string),
        Value::String(path) => match serde_json::from_str::<Vec<String>>(path) {
            Ok(labels) => labels.last().cloned(),
            Err(_) => path
                .rsplit(['>', '→'])
                .find(|label| !label.trim().is_empty())
                .map(str::to_string),
        },
        _ => None,
    }
}

/// Whether a step pastes: Command-V, or a menu item named Paste, such as Edit > Paste or Paste
/// and Match Style.
fn pastes(tool: &str, arguments: &Value) -> bool {
    if tool == "invoke_menu" {
        return menu_item(arguments)
            .is_some_and(|item| item.trim().to_lowercase().starts_with("paste"));
    }
    pressed_keys(tool, arguments)
        .is_some_and(|pressed| pressed.contains("cmd") && pressed.contains("v"))
}

/// The keys a key press holds down together, as the driver reads them on macOS; `None` for a
/// step that presses no keys.
fn pressed_keys(tool: &str, arguments: &Value) -> Option<BTreeSet<String>> {
    let key_step = KEY_STEPS.contains(&tool.to_ascii_lowercase().as_str());
    let names: Vec<&str> = match tool {
        "hotkey" => arguments["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(arguments["keys"].as_str())
            .chain(
                arguments["modifiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .collect(),
        "press_key" | "press" | "key" | "keypress" => arguments["modifiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(arguments["key"].as_str())
            .collect(),
        _ if key_step => arguments["modifiers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(arguments["key"].as_str().or(Some(tool)))
            .collect(),
        _ => return None,
    };
    Some(
        names
            .iter()
            .flat_map(|name| name.split('+'))
            .map(canonical_key)
            .filter(|key| !key.is_empty())
            .collect(),
    )
}

/// A key's name as the driver reads it on macOS.
fn canonical_key(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let compact: String = if lower.chars().count() < 2 {
        lower
    } else {
        lower
            .chars()
            .filter(|c| !matches!(c, ' ' | '_' | '-'))
            .collect()
    };
    match compact.as_str() {
        "command" | "super" | "meta" | "win" | "⌘" => "cmd",
        "alt" | "opt" | "⌥" => "option",
        "control" | "⌃" => "ctrl",
        "delete" | "bksp" | "⌫" => "backspace",
        other => other,
    }
    .to_string()
}

/// The text a step types or sets, if it does.
fn entered_text<'a>(tool: &str, arguments: &'a Value) -> Option<&'a str> {
    match tool {
        "type_text" | "type_text_chars" | "type" => arguments["text"].as_str(),
        "set_value" | "set" => arguments["value"].as_str(),
        _ => None,
    }
}

/// The text a step types with a line break, if it does.
fn typed_line(tool: &str, arguments: &Value) -> Option<String> {
    let text = entered_text(tool, arguments)?;
    text.contains(['\n', '\r']).then(|| text.to_string())
}

#[cfg(test)]
#[path = "worker_gate_tests.rs"]
mod tests;
