//! JT fits a `computer_use` task's `browser_action` to what the desktop helper takes, so a call
//! whose meaning is clear runs the first time: placeholders are left out, a new tab or window
//! with a destination opens that destination, and a task for one browser acts on that browser,
//! in one of its windows on the screen, which the helper drives without bringing it to the front.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::tools::app_scope;

/// The actions that make a new tab or window; with a destination, each is also an `open_in`.
const OPENING_SURFACES: &[&str] = &["open_tab", "open_window", "open_private_window"];
/// The arguments a model may fill with an empty placeholder, which the helper refuses.
const OPTIONAL_ARGUMENTS: &[&str] = &["url", "query", "open_in", "bundle_id", "window_id"];

fn text<'a>(call: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    call.get(name).and_then(Value::as_str)
}

/// `arguments` in the shape the helper takes, whichever app the task is for.
pub(super) fn fit_shape(arguments: &Value) -> Value {
    let Some(mut call) = arguments.as_object().cloned() else {
        return arguments.clone();
    };
    call.retain(|name, value| {
        !OPTIONAL_ARGUMENTS.contains(&name.as_str())
            || !(value.is_null()
                || value.as_str().is_some_and(|value| value.trim().is_empty())
                || value.as_u64() == Some(0))
    });
    if let Some(surface) = text(&call, "action")
        .filter(|action| OPENING_SURFACES.contains(action))
        .map(str::to_string)
        && text(&call, "open_in").is_none_or(|open_in| open_in == surface)
    {
        let action = match (call.contains_key("url"), call.contains_key("query")) {
            (true, false) => Some("open_url"),
            (false, true) => Some("open_web_search"),
            (true, true) | (false, false) => None,
        };
        if let Some(action) = action {
            call.insert("action".to_string(), json!(action));
            call.insert("open_in".to_string(), json!(surface));
        }
    }
    // A new window is made in no existing one.
    if ["action", "open_in"].iter().any(|name| {
        matches!(
            text(&call, name),
            Some("open_window" | "open_private_window")
        )
    }) {
        call.remove("window_id");
    }
    Value::Object(call)
}

/// The bundle id of the browser `app`, the one app the task is for; `None` when it is no
/// browser JT knows, or the driver's app list does not tell its id.
pub(super) fn browser_id(app: &str, records: &[&Value]) -> Option<String> {
    records
        .iter()
        .filter(|record| app_scope::is_app(record, app))
        .filter_map(|record| record["bundle_id"].as_str())
        .find(|bundle_id| app_scope::is_browser(bundle_id))
        .or_else(|| (app.contains('.') && app_scope::is_browser(app)).then_some(app))
        .map(str::to_string)
}

/// The call on the task's own browser, whose bundle id is `browser`: a call that names no
/// browser, or that browser by its name, gets its bundle id; one that opens a tab gets one of
/// its windows on the screen, unless it already names one. A call naming another browser is left
/// for the gate to refuse. `windows` is the driver's window list.
pub(super) fn fit_to_browser(
    call: &Value,
    app: &str,
    browser: &str,
    records: &[&Value],
    windows: Option<&Value>,
) -> Value {
    let Some(mut fitted) = call.as_object().cloned() else {
        return call.clone();
    };
    let own = match fitted.get("bundle_id") {
        None => true,
        Some(Value::String(named)) => {
            app_scope::is_app(&json!({ "name": named }), app)
                || app_scope::is_app(&json!({ "name": named }), browser)
        }
        Some(_) => false,
    };
    if !own {
        return call.clone();
    }
    fitted.insert("bundle_id".to_string(), json!(browser));
    let opens_tab = match text(&fitted, "action") {
        Some("open_tab") => true,
        Some("open_url" | "open_web_search") => {
            text(&fitted, "open_in").is_none_or(|open_in| open_in == "open_tab")
        }
        _ => false,
    };
    if !opens_tab {
        return Value::Object(fitted);
    }
    let Some(windows) = windows.and_then(|windows| windows["windows"].as_array()) else {
        return Value::Object(fitted);
    };
    let usable = || {
        windows.iter().filter(|window| {
            window["is_on_screen"] == true
                && window["layer"] == 0
                && window["kind"].is_null()
                && window["window_id"].as_u64().is_some_and(|id| id > 0)
                && records.iter().any(|record| {
                    record["pid"] == window["pid"]
                        && record["bundle_id"]
                            .as_str()
                            .is_some_and(|id| id.eq_ignore_ascii_case(browser))
                })
        })
    };
    if let Some(named) = fitted.get("window_id")
        && usable().any(|window| window["window_id"] == *named)
    {
        return Value::Object(fitted);
    }
    // A browser's own popups, such as its status bubble, are windows without a title.
    let front = usable().max_by_key(|window| {
        (
            window["title"]
                .as_str()
                .is_some_and(|title| !title.is_empty()),
            window["z_index"].as_i64(),
        )
    });
    match front {
        Some(window) => fitted.insert("window_id".to_string(), window["window_id"].clone()),
        None => fitted.remove("window_id"),
    };
    Value::Object(fitted)
}
